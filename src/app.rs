use crate::audio::{analyze_clip_trim, analyze_music_file, snap_clips_to_beats, BeatAnalysis};
use crate::config::{AppConfig, EncoderChoice, OutputPreset, TransitionPreset};
use crate::ffmpeg::{
    detect_encoder, grab_frame_png, open_folder_in_explorer, play_video, probe_video,
    open_with_default, reveal_file_in_explorer, EncoderKind, Tools, VideoInfo,
};
use crate::library::{
    apply_auto_order, count_archive_clips, fmt_dur, fmt_mtime, fmt_total_dur, fmt_ts, human_size,
    list_archive_subfolders, list_subfolders_ex, scan_archive_clips, scan_clips_ex,
    scan_compiled_videos, scan_saved_thumbnails, AutoOrderPreset, ClipEntry, CompiledVideoEntry,
    SavedThumbEntry, ALL_ARCHIVE_LABEL, ALL_CLIPS_LABEL, ARCHIVE_TOP_LEVEL_LABEL, TOP_LEVEL_LABEL,
};
use crate::music::PreviewPlayer;
use crate::music_ui::MusicPickTarget;
use crate::stitch::{
    compute_beat_window_secs, effective_move_to_archive, run_stitch, ClipSegment,
    CompanionShortAiConfig, KillMontageConfig, StitchJob,
};
use crate::thumbnail::{
    decode_png_rgba, discover_fonts, is_ultrawide, render_thumbnail, save_thumbnail_jpg,
    save_thumbnail_jpg_to,
    solid_placeholder, FontInfo, ThumbAspect, ThumbParams, TEXT_COLORS,
};
use eframe::egui::{self, Color32, ColorImage, RichText, TextureHandle, TextureOptions, Vec2};
use image::RgbaImage;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use crate::preview_player::{PreviewFraming, VideoPreviewPlayer};
use crate::theme::{
    banner_frame, card_frame, danger_button, draw_scroll_overflow_cue, elevated_card_frame,
    nav_tab, pill, primary_cta, row_frame, secondary_button, step_header, studio_progress_bar,
    ACCENT, BG_OBSIDIAN as BG_DARK, CARD_BG as PANEL_DARK, COLOR_AI, COLOR_ERR, COLOR_INFO,
    COLOR_OK, COLOR_WARN, TEXT_MAIN, TEXT_MUTED,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Stitcher,
    MyVideos,
    Thumbnail,
    Music,
    Shorts,
    YouTube,
}

enum BgEvent {
    EncoderDetected(EncoderKind),
    ClipProbed {
        path: PathBuf,
        info: VideoInfo,
    },
    CompiledProbed {
        path: PathBuf,
        info: VideoInfo,
        thumb_rgba: Option<RgbaImage>,
    },
    TrimProgress {
        done: usize,
        total: usize,
        path: PathBuf,
        range: (f64, f64),
    },
    TrimFinished,
    MusicAnalyzed {
        path: PathBuf,
        result: Result<BeatAnalysis, String>,
    },
    StitchProgress {
        pct: f32,
        msg: String,
    },
    StitchFinished(Result<(PathBuf, Option<PathBuf>, usize, Vec<String>, String), String>),
    ThumbVideoLoaded {
        path: PathBuf,
        info: VideoInfo,
    },
    ThumbFrameLoaded {
        path: PathBuf,
        timestamp: f64,
        rgba: RgbaImage,
    },
    ThumbSampleLoaded {
        path: PathBuf,
        idx: usize,
        timestamp: f64,
        rgba: RgbaImage,
    },
    Error(String),
    OllamaProbe {
        models: Result<Vec<String>, String>,
        manual: bool,
    },
    AiBestFrame {
        path: PathBuf,
        result: Result<crate::ollama::BestFrameOutcome, String>,
    },
    AiSuggest {
        path: PathBuf,
        result: Result<crate::ollama::SuggestResult, String>,
    },
    AiProgress(String),
    AiOpener(Result<crate::ollama::OpenerOutcome, String>),
    AiOrder(Result<crate::ollama::OrderOutcome, String>),
    ClipThumbLoaded {
        path: PathBuf,
        rgba: RgbaImage,
    },
    TransitionPreviewReady(Result<PathBuf, String>),
    UpdateChecked(Option<crate::updates::UpdateInfo>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipSourceMode {
    Active,
    Archive,
}

pub struct ClipFarmApp {
    config: AppConfig,
    tools: Tools,
    detected_encoder: EncoderKind,
    tab: Tab,
    show_settings: bool,

    // Background messaging
    tx: Sender<BgEvent>,
    rx: Receiver<BgEvent>,

    // Tab 1: Stitcher
    clip_source: ClipSourceMode,
    subfolders: Vec<String>,
    selected_folder: String,
    archive_subfolders: Vec<String>,
    selected_archive_folder: String,
    archive_clip_count: usize,
    clips: Vec<ClipEntry>,
    probing_paths: HashSet<PathBuf>,
    music_path: Option<PathBuf>,
    music_analysis: Option<BeatAnalysis>,
    music_analyzing: bool,
    stitch_music_preview: PreviewPlayer,
    trim_scanning: bool,
    stitching: bool,
    stitch_progress: f32,
    stitch_status: String,
    stitch_cancel: Arc<AtomicBool>,
    last_output: Option<PathBuf>,
    last_companion_short: Option<PathBuf>,
    clip_thumbs: HashMap<PathBuf, TextureHandle>,
    clip_thumb_pending: HashSet<PathBuf>,
    clip_thumb_queue: VecDeque<PathBuf>,
    clip_thumb_worker_busy: bool,
    clip_order_undo: Vec<Vec<PathBuf>>,
    dragging_clip_idx: Option<usize>,
    tx_preview_busy: bool,
    // Setup Presets UI state
    selected_preset_name: String,
    preset_name_input: String,
    preset_rename_target: Option<String>,
    preset_rename_input: String,
    ultrawide_hint_shown: bool,

    // Tab 2: My Videos
    compiled_videos: Vec<CompiledVideoEntry>,
    compiled_thumbs: HashMap<PathBuf, TextureHandle>,
    compiled_probing: HashSet<PathBuf>,
    saved_thumbs: Vec<SavedThumbEntry>,
    saved_thumb_tex: HashMap<PathBuf, TextureHandle>,

    // Tab 3: Thumbnail Maker
    fonts: Vec<FontInfo>,
    selected_font_idx: usize,
    thumb_video: Option<PathBuf>,
    thumb_info: Option<VideoInfo>,
    thumb_time: f64,
    thumb_src_frame: Option<RgbaImage>,
    thumb_rendered: Option<RgbaImage>,
    thumb_preview_tex: Option<TextureHandle>,
    thumb_samples: Vec<Option<(f64, TextureHandle)>>,
    thumb_params: ThumbParams,
    thumb_dirty: bool,
    thumb_loading_frame: bool,
    thumb_last_saved: Option<PathBuf>,
    thumb_last_saved_short: Option<PathBuf>,
    thumb_paired_short: Option<PathBuf>,
    thumb_create_both: bool,
    thumb_preview_short: bool,
    thumb_status: String,
    /// (ok, message) of the last save attempt; shown as a green/red banner until dismissed.
    thumb_save_result: Option<(bool, String)>,

    // Global status
    status_msg: String,
    status_is_err: bool,

    // Tab 4: Music Library
    music: crate::music_ui::MusicUi,
    shorts: crate::shorts_ui::ShortsUi,
    youtube: crate::youtube_ui::YouTubeUi,

    // Optional local AI (Ollama)
    ollama_models: Vec<String>,
    /// None = not probed yet, Some(true) = reachable, Some(false) = not detected.
    ollama_detected: Option<bool>,
    ollama_probing: bool,
    ollama_probe_msg: String,
    ollama_last_probe: std::time::Instant,
    ollama_installed: bool,
    available_update: Option<crate::updates::UpdateInfo>,
    update_dismissed: bool,
    ai_thumb_busy: bool,
    ai_thumb_status: String,
    ai_thumb_err: bool,
    ai_lines: Vec<String>,
    ai_title: String,
    ai_tags: String,
    ai_opener_busy: bool,
    ai_opener_status: String,
    ai_opener_err: bool,
    ai_thumb_cancel: Arc<AtomicBool>,
    ai_opener_cancel: Arc<AtomicBool>,
    ai_thumb_started: Option<std::time::Instant>,
    ai_opener_started: Option<std::time::Instant>,

    // In-app playable video previews & AI clip badges
    stitcher_player: VideoPreviewPlayer,
    my_videos_player: VideoPreviewPlayer,
    thumb_player: VideoPreviewPlayer,
    thumb_live_mode: bool,
    ai_clip_badges: HashMap<PathBuf, (String, String)>,
    logo_tex: Option<TextureHandle>,
}

impl ClipFarmApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);

        let config = AppConfig::load();
        let tools = Tools::discover(
            config.ffmpeg_path.as_deref(),
            config.ffprobe_path.as_deref(),
            config.ffplay_path.as_deref(),
        );
        let fonts = discover_fonts();
        let (tx, rx) = mpsc::channel();

        let mut thumb_params = ThumbParams::default();
        if let Some(f) = fonts.first() {
            thumb_params.font_path = Some(f.path.clone());
        }

        let mut app = Self {
            config,
            tools,
            detected_encoder: EncoderKind::Libx264,
            tab: Tab::Stitcher,
            show_settings: false,
            tx,
            rx,
            clip_source: ClipSourceMode::Active,
            subfolders: Vec::new(),
            selected_folder: ALL_CLIPS_LABEL.to_string(),
            archive_subfolders: Vec::new(),
            selected_archive_folder: ALL_ARCHIVE_LABEL.to_string(),
            archive_clip_count: 0,
            clips: Vec::new(),
            probing_paths: HashSet::new(),
            music_path: None,
            music_analysis: None,
            music_analyzing: false,
            stitch_music_preview: PreviewPlayer::new(),
            trim_scanning: false,
            stitching: false,
            stitch_progress: 0.0,
            stitch_status: String::new(),
            stitch_cancel: Arc::new(AtomicBool::new(false)),
            last_output: None,
            last_companion_short: None,
            clip_thumbs: HashMap::new(),
            clip_thumb_pending: HashSet::new(),
            clip_thumb_queue: VecDeque::new(),
            clip_thumb_worker_busy: false,
            clip_order_undo: Vec::new(),
            dragging_clip_idx: None,
            tx_preview_busy: false,
            selected_preset_name: String::new(),
            preset_name_input: String::new(),
            preset_rename_target: None,
            preset_rename_input: String::new(),
            ultrawide_hint_shown: false,
            compiled_videos: Vec::new(),
            compiled_thumbs: HashMap::new(),
            compiled_probing: HashSet::new(),
            saved_thumbs: Vec::new(),
            saved_thumb_tex: HashMap::new(),
            fonts,
            selected_font_idx: 0,
            thumb_video: None,
            thumb_info: None,
            thumb_time: 0.0,
            thumb_src_frame: None,
            thumb_rendered: None,
            thumb_preview_tex: None,
            thumb_samples: vec![None; 6],
            thumb_params,
            thumb_dirty: false,
            thumb_loading_frame: false,
            thumb_last_saved: None,
            thumb_last_saved_short: None,
            thumb_paired_short: None,
            thumb_create_both: true,
            thumb_preview_short: false,
            thumb_status: String::new(),
            thumb_save_result: None,
            status_msg: "Ready.".to_string(),
            status_is_err: false,
            music: crate::music_ui::MusicUi::new(),
            shorts: crate::shorts_ui::ShortsUi::new(),
            youtube: crate::youtube_ui::YouTubeUi::new(),
            ollama_models: Vec::new(),
            ollama_detected: None,
            ollama_probing: false,
            ollama_probe_msg: String::new(),
            ollama_last_probe: std::time::Instant::now(),
            ollama_installed: crate::ollama::find_ollama_executable().is_some(),
            available_update: None,
            update_dismissed: false,
            ai_thumb_busy: false,
            ai_thumb_status: String::new(),
            ai_thumb_err: false,
            ai_lines: Vec::new(),
            ai_title: String::new(),
            ai_tags: String::new(),
            ai_opener_busy: false,
            ai_opener_status: String::new(),
            ai_opener_err: false,
            ai_thumb_cancel: Arc::new(AtomicBool::new(false)),
            ai_opener_cancel: Arc::new(AtomicBool::new(false)),
            ai_thumb_started: None,
            ai_opener_started: None,
            stitcher_player: VideoPreviewPlayer::new("stitcher_live_preview"),
            my_videos_player: VideoPreviewPlayer::new("my_videos_live_preview"),
            thumb_player: VideoPreviewPlayer::new("thumb_live_preview"),
            thumb_live_mode: false,
            ai_clip_badges: HashMap::new(),
            logo_tex: image::load_from_memory(include_bytes!("../assets/clipfarm.png")).ok().map(|im| rgba_to_tex(&cc.egui_ctx, "clipfarm_logo", &im.into_rgba8())),
        };

        app.spawn_encoder_detection();
        app.refresh_clips();
        app.refresh_compiled();
        // Quiet, non-blocking Ollama probe (2s timeout) so Settings & header show live status.
        app.probe_ollama(false);
        if app.config.check_updates_on_startup {
            let tx = app.tx.clone();
            std::thread::spawn(move || {
                let info = crate::updates::check_latest_release(env!("CARGO_PKG_VERSION"));
                let _ = tx.send(BgEvent::UpdateChecked(info));
            });
        }
        app
    }

    fn probe_ollama(&mut self, manual: bool) {
        if self.ollama_probing {
            return;
        }
        self.ollama_probing = true;
        self.ollama_last_probe = std::time::Instant::now();
        if manual {
            self.ollama_probe_msg = "Checking Ollama...".to_string();
        }
        let url = self.config.ollama_url.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let models = crate::ollama::list_models(&url, 2);
            let _ = tx.send(BgEvent::OllamaProbe { models, manual });
        });
    }

    fn ai_on(&self) -> bool {
        self.config.ai_enabled
    }

    /// True only when Local AI is enabled AND Ollama is live-reachable with at least one model.
    fn ai_ready(&self) -> bool {
        self.config.ai_enabled
            && self.ollama_detected == Some(true)
            && !self.ollama_models.is_empty()
    }

    fn push_clip_order_undo(&mut self) {
        let snapshot: Vec<PathBuf> = self.clips.iter().map(|c| c.path.clone()).collect();
        if self.clip_order_undo.last() == Some(&snapshot) {
            return;
        }
        self.clip_order_undo.push(snapshot);
        if self.clip_order_undo.len() > 20 {
            self.clip_order_undo.remove(0);
        }
    }

    fn undo_clip_order(&mut self) -> bool {
        let Some(prev_paths) = self.clip_order_undo.pop() else {
            return false;
        };
        let mut by_path: HashMap<PathBuf, ClipEntry> = self
            .clips
            .drain(..)
            .map(|c| (c.path.clone(), c))
            .collect();
        let mut restored = Vec::with_capacity(by_path.len());
        for p in prev_paths {
            if let Some(c) = by_path.remove(&p) {
                restored.push(c);
            }
        }
        for (_, c) in by_path {
            restored.push(c);
        }
        self.clips = restored;
        self.set_status("Undid last clip reorder.", false);
        true
    }

    fn pump_clip_thumb_worker(&mut self) {
        if self.clip_thumb_worker_busy {
            return;
        }
        let Some(ff) = self.tools.ffmpeg.clone() else {
            return;
        };
        while let Some(path) = self.clip_thumb_queue.pop_front() {
            if self.clip_thumbs.contains_key(&path) || !path.is_file() {
                self.clip_thumb_pending.remove(&path);
                continue;
            }
            self.clip_thumb_worker_busy = true;
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let rgba = grab_frame_png(&ff, &path, 1.0, Some(96))
                    .or_else(|_| grab_frame_png(&ff, &path, 0.0, Some(96)))
                    .ok()
                    .and_then(|png| decode_png_rgba(&png).ok())
                    .map(|img| {
                        image::imageops::resize(
                            &img,
                            96,
                            54,
                            image::imageops::FilterType::Triangle,
                        )
                    });
                if let Some(rgba) = rgba {
                    let _ = tx.send(BgEvent::ClipThumbLoaded { path, rgba });
                } else {
                    // Send 1x1 dark placeholder so worker advances
                    let _ = tx.send(BgEvent::ClipThumbLoaded {
                        path,
                        rgba: image::RgbaImage::from_pixel(1, 1, image::Rgba([20, 24, 34, 255])),
                    });
                }
            });
            break;
        }
    }

    fn queue_missing_clip_thumbs(&mut self) {
        for clip in &self.clips {
            if !self.clip_thumbs.contains_key(&clip.path)
                && !self.clip_thumb_pending.contains(&clip.path)
            {
                self.clip_thumb_pending.insert(clip.path.clone());
                self.clip_thumb_queue.push_back(clip.path.clone());
            }
        }
        self.pump_clip_thumb_worker();
    }

    fn start_transition_preview(&mut self) {
        if self.tx_preview_busy {
            return;
        }
        let Some(ff) = self.tools.ffmpeg.clone() else {
            self.set_status("FFmpeg not found for transition preview.", true);
            return;
        };
        let selected: Vec<PathBuf> = self
            .clips
            .iter()
            .filter(|c| c.included && c.path.is_file())
            .take(2)
            .map(|c| c.path.clone())
            .collect();
        let clip_a = selected.first().cloned();
        let clip_b = selected.get(1).cloned();
        let transition = self.config.transition;
        let dur = self.config.transition_dur;
        self.tx_preview_busy = true;
        self.set_status(&format!("Rendering {} transition preview...", transition.label()), false);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = crate::preview_player::render_transition_preview(
                &ff,
                transition,
                dur,
                clip_a.as_deref(),
                clip_b.as_deref(),
            );
            let _ = tx.send(BgEvent::TransitionPreviewReady(res));
        });
    }

    fn add_dropped_video_files(&mut self, paths: Vec<PathBuf>) {
        let mut added = 0usize;
        let existing: HashSet<PathBuf> = self.clips.iter().map(|c| c.path.clone()).collect();
        for p in paths {
            if !p.is_file() || existing.contains(&p) {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(ext.as_str(), "mp4" | "mkv" | "mov" | "avi" | "webm" | "flv" | "ts") {
                continue;
            }
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("clip.mp4")
                .to_string();
            let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let mtime = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            self.clips.push(ClipEntry {
                path: p.clone(),
                name,
                subfolder: String::new(),
                size,
                mtime,
                included: true,
                duration: None,
                width: None,
                height: None,
                trim_range: None,
            });
            added += 1;
        }
        if added > 0 {
            self.spawn_clip_probes();
        self.queue_missing_clip_thumbs();
            self.queue_missing_clip_thumbs();
            self.set_status(&format!("Added {added} dropped video clip(s) to the stitch list."), false);
        }
    }

    fn ai_model(&self) -> String {
        crate::ollama::resolve_model(&self.config.ollama_model, &self.ollama_models)
    }

    /// Runs an AI job, turning a panic into an error so the busy spinner always clears.
    fn ai_guard<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
            Ok(r) => r,
            Err(_) => Err("The AI request failed unexpectedly. Try again.".to_string()),
        }
    }

    fn ai_elapsed_label(started: Option<std::time::Instant>) -> String {
        match started {
            Some(t) => format!("{}s", t.elapsed().as_secs()),
            None => String::new(),
        }
    }

    fn start_ai_best_frame(&mut self) {
        if !self.ai_ready() {
            self.ai_thumb_status = "Ollama is not running. Start Ollama to use AI features.".to_string();
            self.ai_thumb_err = true;
            self.probe_ollama(false);
            return;
        }
        if self.ai_thumb_busy {
            return;
        }
        let Some(path) = self.thumb_video.clone() else {
            self.ai_thumb_status = "Load a video first.".to_string();
            self.ai_thumb_err = true;
            return;
        };
        let Some(ff) = self.tools.ffmpeg.clone() else {
            self.ai_thumb_status = "FFmpeg not found.".to_string();
            self.ai_thumb_err = true;
            return;
        };
        let dur = self.thumb_info.as_ref().map(|i| i.duration).unwrap_or(0.0);
        if dur <= 0.0 {
            self.ai_thumb_status = "Still loading the video, try again in a moment.".to_string();
            self.ai_thumb_err = true;
            return;
        }
        let url = self.config.ollama_url.clone();
        let model = self.ai_model();
        let vibe = self.config.ai_vibe_hint.clone();
        self.ai_thumb_busy = true;
        self.ai_thumb_err = false;
        self.ai_thumb_status = format!("Asking {model}... (scanning for peak-action frames)");
        self.ai_thumb_started = Some(std::time::Instant::now());
        let cancel = Arc::new(AtomicBool::new(false));
        self.ai_thumb_cancel = cancel.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = Self::ai_guard(|| crate::ollama::pick_best_frame(&ff, &path, dur, &url, &model, Some(&cancel), &vibe));
            let _ = tx.send(BgEvent::AiBestFrame { path, result });
        });
    }

    fn start_ai_suggest(&mut self) {
        if !self.ai_ready() {
            self.ai_thumb_status = "Ollama is not running. Start Ollama to use AI features.".to_string();
            self.ai_thumb_err = true;
            self.probe_ollama(false);
            return;
        }
        if self.ai_thumb_busy {
            return;
        }
        let Some(path) = self.thumb_video.clone() else {
            self.ai_thumb_status = "Load a video first.".to_string();
            self.ai_thumb_err = true;
            return;
        };
        let Some(frame) = self.thumb_src_frame.clone() else {
            self.ai_thumb_status = "Wait for a frame to load first.".to_string();
            self.ai_thumb_err = true;
            return;
        };
        let url = self.config.ollama_url.clone();
        let model = self.ai_model();
        let vibe = self.config.ai_vibe_hint.clone();
        self.ai_thumb_busy = true;
        self.ai_thumb_err = false;
        self.ai_thumb_status = format!("Asking {model}...");
        self.ai_thumb_started = Some(std::time::Instant::now());
        let cancel = Arc::new(AtomicBool::new(false));
        self.ai_thumb_cancel = cancel.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("video").to_string();
            let result = Self::ai_guard(|| crate::ollama::suggest_text(&frame, &name, &url, &model, Some(&cancel), &vibe).map(|(r, _)| r));
            let _ = tx.send(BgEvent::AiSuggest { path, result });
        });
    }

    fn start_ai_opener(&mut self) {
        if !self.ai_ready() {
            self.ai_opener_status = "Ollama is not running. Start Ollama to use AI features.".to_string();
            self.ai_opener_err = true;
            self.probe_ollama(false);
            return;
        }
        if self.ai_opener_busy || self.stitching {
            return;
        }
        let Some(ff) = self.tools.ffmpeg.clone() else {
            self.ai_opener_status = "FFmpeg not found.".to_string();
            self.ai_opener_err = true;
            return;
        };
        let fp = self.tools.ffprobe.clone();
        let clips: Vec<(PathBuf, Option<f64>, Option<(f64, f64)>)> = self
            .clips
            .iter()
            .filter(|c| c.included)
            .map(|c| {
                let trim = if self.config.auto_trim_enabled { c.trim_range } else { None };
                (c.path.clone(), c.duration, trim)
            })
            .collect();
        if clips.len() < 2 {
            self.ai_opener_status = "Include at least 2 clips first.".to_string();
            self.ai_opener_err = true;
            return;
        }
        let url = self.config.ollama_url.clone();
        let model = self.ai_model();
        let vibe = self.config.ai_vibe_hint.clone();
        self.ai_opener_busy = true;
        self.ai_opener_err = false;
        self.ai_opener_status = format!("Asking {model}... (finding each clip's peak moment)");
        self.ai_opener_started = Some(std::time::Instant::now());
        let cancel = Arc::new(AtomicBool::new(false));
        self.ai_opener_cancel = cancel.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = Self::ai_guard(|| crate::ollama::pick_opener(&ff, fp.as_deref(), &clips, &url, &model, Some(&cancel), &vibe));
            let _ = tx.send(BgEvent::AiOpener(result));
        });
    }


    fn start_ai_order(&mut self) {
        if !self.ai_ready() {
            self.ai_opener_status = "Ollama is not running. Start Ollama to use AI features.".to_string();
            self.ai_opener_err = true;
            self.probe_ollama(false);
            return;
        }
        if self.ai_opener_busy || self.stitching {
            return;
        }
        let Some(ff) = self.tools.ffmpeg.clone() else {
            self.ai_opener_status = "FFmpeg not found.".to_string();
            self.ai_opener_err = true;
            return;
        };
        let fp = self.tools.ffprobe.clone();
        let clips: Vec<(PathBuf, Option<f64>, Option<(f64, f64)>)> = self
            .clips
            .iter()
            .filter(|c| c.included)
            .map(|c| {
                let trim = if self.config.auto_trim_enabled { c.trim_range } else { None };
                (c.path.clone(), c.duration, trim)
            })
            .collect();
        if clips.len() < 2 {
            self.ai_opener_status = "Include at least 2 clips first.".to_string();
            self.ai_opener_err = true;
            return;
        }
        let url = self.config.ollama_url.clone();
        let model = self.ai_model();
        let vibe = self.config.ai_vibe_hint.clone();
        self.ai_opener_busy = true;
        self.ai_opener_err = false;
        self.ai_opener_status = format!("AI scoring clips: 0 / {}...", clips.len());
        self.ai_opener_started = Some(std::time::Instant::now());
        let cancel = Arc::new(AtomicBool::new(false));
        self.ai_opener_cancel = cancel.clone();
        let tx = self.tx.clone();
        let tx_prog = tx.clone();
        std::thread::spawn(move || {
            let cache_path = crate::ollama::ai_score_cache_path();
            let result = Self::ai_guard(|| {
                crate::ollama::order_clips_with_progress(
                    &ff,
                    fp.as_deref(),
                    &clips,
                    &url,
                    &model,
                    Some(&cancel),
                    &vibe,
                    &cache_path,
                    |msg| {
                        let _ = tx_prog.send(BgEvent::AiProgress(msg.to_string()));
                    },
                )
            });
            let _ = tx.send(BgEvent::AiOrder(result));
        });
    }

    fn spawn_encoder_detection(&self) {
        if let Some(ff) = self.tools.ffmpeg.clone() {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let enc = detect_encoder(&ff);
                let _ = tx.send(BgEvent::EncoderDetected(enc));
            });
        }
    }

    fn rediscover_tools(&mut self) {
        self.tools = Tools::discover(
            self.config.ffmpeg_path.as_deref(),
            self.config.ffprobe_path.as_deref(),
            self.config.ffplay_path.as_deref(),
        );
        self.spawn_encoder_detection();
    }

    fn refresh_clips(&mut self) {
        self.subfolders = list_subfolders_ex(
            &self.config.clips_dir,
            &self.config.output_dir,
            &self.config.archive_dir,
            Some(&self.config.music_dir),
        );
        self.archive_subfolders = list_archive_subfolders(&self.config.archive_dir);
        self.archive_clip_count = count_archive_clips(&self.config.archive_dir);

        match self.clip_source {
            ClipSourceMode::Active => {
                if self.selected_folder != ALL_CLIPS_LABEL
                    && self.selected_folder != TOP_LEVEL_LABEL
                    && !self.subfolders.contains(&self.selected_folder)
                {
                    self.selected_folder = ALL_CLIPS_LABEL.to_string();
                }
                self.clips = scan_clips_ex(
                    &self.config.clips_dir,
                    &self.config.output_dir,
                    &self.config.archive_dir,
                    Some(&self.config.music_dir),
                    &self.selected_folder,
                );
            }
            ClipSourceMode::Archive => {
                if self.selected_archive_folder != ALL_ARCHIVE_LABEL
                    && self.selected_archive_folder != ARCHIVE_TOP_LEVEL_LABEL
                    && !self.archive_subfolders.contains(&self.selected_archive_folder)
                {
                    self.selected_archive_folder = ALL_ARCHIVE_LABEL.to_string();
                }
                self.clips = scan_archive_clips(
                    &self.config.archive_dir,
                    &self.selected_archive_folder,
                );
            }
        }
        self.probing_paths.clear();
        self.spawn_clip_probes();
    }

    fn spawn_clip_probes(&mut self) {
        let Some(fp) = self.tools.ffprobe.clone() else {
            return;
        };
        let to_probe: Vec<PathBuf> = self
            .clips
            .iter()
            .filter(|c| c.duration.is_none() && !self.probing_paths.contains(&c.path))
            .map(|c| c.path.clone())
            .collect();
        for p in &to_probe {
            self.probing_paths.insert(p.clone());
        }
        if to_probe.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            for path in to_probe {
                if let Ok(info) = probe_video(&fp, &path) {
                    let _ = tx.send(BgEvent::ClipProbed { path, info });
                }
            }
        });
    }

    fn refresh_compiled(&mut self) {
        self.compiled_videos = scan_compiled_videos(&self.config.output_dir);
        self.saved_thumbs = scan_saved_thumbnails(&self.config.output_dir);
        self.compiled_probing.clear();
        let Some(fp) = self.tools.ffprobe.clone() else {
            return;
        };
        let ff = self.tools.ffmpeg.clone();
        let to_probe: Vec<PathBuf> = self
            .compiled_videos
            .iter()
            .map(|v| v.path.clone())
            .collect();
        for p in &to_probe {
            self.compiled_probing.insert(p.clone());
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            for path in to_probe {
                if let Ok(info) = probe_video(&fp, &path) {
                    let thumb_rgba = ff.as_ref().and_then(|ffp| {
                        let ts = (info.duration * 0.2).max(0.5);
                        grab_frame_png(ffp, &path, ts, Some(240))
                            .ok()
                            .and_then(|b| decode_png_rgba(&b).ok())
                    });
                    let _ = tx.send(BgEvent::CompiledProbed {
                        path,
                        info,
                        thumb_rgba,
                    });
                }
            }
        });
    }

    fn open_in_thumbnail_maker(&mut self, path: PathBuf) {
        self.tab = Tab::Thumbnail;
        self.load_thumbnail_video(path);
    }

    fn open_in_youtube_upload(
        &mut self,
        path: PathBuf,
        is_short: bool,
        suggested_title: Option<String>,
        suggested_tags: Option<String>,
        music_credit: Option<String>,
    ) {
        self.stop_all_previews();
        self.refresh_compiled();
        self.youtube
            .load_video(path, is_short, suggested_title, suggested_tags, music_credit);
        self.tab = Tab::YouTube;
    }

    fn load_thumbnail_video(&mut self, path: PathBuf) {
        let Some(fp) = self.tools.ffprobe.clone() else {
            self.set_status("FFprobe not found. Please locate ffmpeg/ffprobe in Settings.", true);
            return;
        };
        let Some(ff) = self.tools.ffmpeg.clone() else {
            self.set_status("FFmpeg not found. Please locate ffmpeg in Settings.", true);
            return;
        };
        self.thumb_video = Some(path.clone());
        self.thumb_paired_short = crate::pairing::load_pair_for_video(&path)
            .map(|pair| pair.companion_short)
            .filter(|sp| sp != &path);
        self.thumb_preview_short = false;
        self.thumb_last_saved_short = None;
        self.thumb_info = None;
        self.thumb_src_frame = None;
        self.thumb_rendered = None;
        self.thumb_preview_tex = None;
        self.thumb_samples = vec![None; 6];
        self.thumb_loading_frame = true;
        self.thumb_status = "Loading video & sample frames...".to_string();
        self.ai_lines.clear();
        self.ai_title.clear();
        self.ai_tags.clear();
        if !self.ai_thumb_busy {
            self.ai_thumb_status.clear();
        }

        let tx = self.tx.clone();
        std::thread::spawn(move || match probe_video(&fp, &path) {
            Ok(info) => {
                let dur = info.duration.max(0.1);
                let _ = tx.send(BgEvent::ThumbVideoLoaded {
                    path: path.clone(),
                    info: info.clone(),
                });
                let initial_t = (dur * 0.25).clamp(0.0, (dur - 0.1).max(0.0));
                if let Ok(png) = grab_frame_png(&ff, &path, initial_t, None) {
                    if let Ok(rgba) = decode_png_rgba(&png) {
                        let _ = tx.send(BgEvent::ThumbFrameLoaded {
                            path: path.clone(),
                            timestamp: initial_t,
                            rgba,
                        });
                    }
                }
                // Extract 6 sample frames across the video
                for idx in 0..6 {
                    let frac = (idx as f64 + 0.5) / 6.0;
                    let ts = (dur * frac).clamp(0.0, (dur - 0.1).max(0.0));
                    if let Ok(png) = grab_frame_png(&ff, &path, ts, Some(180)) {
                        if let Ok(rgba) = decode_png_rgba(&png) {
                            let _ = tx.send(BgEvent::ThumbSampleLoaded {
                                path: path.clone(),
                                idx,
                                timestamp: ts,
                                rgba,
                            });
                        }
                    }
                }
            }
            Err(e) => {
                let _ = tx.send(BgEvent::Error(e));
            }
        });
    }

    fn request_thumb_frame(&mut self, ts: f64) {
        let Some(path) = self.thumb_video.clone() else {
            return;
        };
        let Some(ff) = self.tools.ffmpeg.clone() else {
            return;
        };
        let max_t = self
            .thumb_info
            .as_ref()
            .map(|i| (i.duration - 0.05).max(0.0))
            .unwrap_or(ts);
        let ts = ts.clamp(0.0, max_t);
        self.thumb_time = ts;
        self.thumb_loading_frame = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || match grab_frame_png(&ff, &path, ts, None) {
            Ok(png) => match decode_png_rgba(&png) {
                Ok(rgba) => {
                    let _ = tx.send(BgEvent::ThumbFrameLoaded {
                        path,
                        timestamp: ts,
                        rgba,
                    });
                }
                Err(e) => {
                    let _ = tx.send(BgEvent::Error(e));
                }
            },
            Err(e) => {
                let _ = tx.send(BgEvent::Error(e));
            }
        });
    }

    fn start_trim_scan(&mut self) {
        if self.trim_scanning || self.stitching {
            return;
        }
        let Some(ff) = self.tools.ffmpeg.clone() else {
            self.set_status("FFmpeg not found.", true);
            return;
        };
        let targets: Vec<(PathBuf, f64)> = self
            .clips
            .iter()
            .filter(|c| c.included)
            .filter_map(|c| c.duration.map(|d| (c.path.clone(), d)))
            .collect();
        if targets.is_empty() {
            self.set_status("No probed included clips to scan.", true);
            return;
        }
        self.trim_scanning = true;
        self.config.auto_trim_enabled = true;
        self.config.save();
        let pad = self.config.trim_pad_secs as f64;
        let min_keep = self.config.trim_min_secs as f64;
        let ai_refine = self.config.auto_trim_ai_refine && self.ai_ready();
        let ollama_url = self.config.ollama_url.clone();
        let ollama_model = self.ai_model();
        let tx = self.tx.clone();
        let total = targets.len();
        self.set_status(&format!("Scanning {total} clip(s) for dead areas..."), false);

        std::thread::spawn(move || {
            for (idx, (path, dur)) in targets.into_iter().enumerate() {
                if let Ok(mut range) = analyze_clip_trim(&ff, &path, dur, pad, min_keep) {
                    if ai_refine && !ollama_url.is_empty() && !ollama_model.is_empty() {
                        range = crate::ollama::refine_trim_with_ai(
                            &ff,
                            &path,
                            dur,
                            range,
                            min_keep,
                            &ollama_url,
                            &ollama_model,
                            None,
                        );
                    }
                    let _ = tx.send(BgEvent::TrimProgress {
                        done: idx + 1,
                        total,
                        path,
                        range,
                    });
                }
            }
            let _ = tx.send(BgEvent::TrimFinished);
        });
    }

    fn pick_music(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .set_title("Choose background music")
            .add_filter("Audio files", &["mp3", "wav", "flac", "m4a", "ogg", "aac", "opus"])
            .pick_file()
        {
            self.music_path = Some(p.clone());
            self.music_analysis = None;
            if let Some(ff) = self.tools.ffmpeg.clone() {
                self.music_analyzing = true;
                self.set_status("Analyzing music BPM & beats...", false);
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let res = analyze_music_file(&ff, &p);
                    let _ = tx.send(BgEvent::MusicAnalyzed { path: p, result: res });
                });
            }
        }
    }

    fn compute_effective_segments(&self) -> Vec<(PathBuf, f64, f64)> {
        let mut raw: Vec<(PathBuf, f64, f64, f64)> = self
            .clips
            .iter()
            .filter(|c| c.included)
            .map(|c| {
                let dur = c.duration.unwrap_or(10.0);
                let (s, e) = if self.config.auto_trim_enabled {
                    c.trim_range.unwrap_or((0.0, dur))
                } else {
                    (0.0, dur)
                };
                (c.path.clone(), s, e, dur)
            })
            .collect();

        if self.config.snap_to_beats {
            if let Some(ref analysis) = self.music_analysis {
                let xfade_d = if self.config.transition.xfade_name().is_some() {
                    self.config.transition_dur as f64
                } else {
                    0.0
                };
                let tuples: Vec<(f64, f64, f64)> =
                    raw.iter().map(|(_, s, e, orig)| (*s, *e, *orig)).collect();
                let snapped = snap_clips_to_beats(
                    &tuples,
                    xfade_d,
                    &analysis.beats,
                    self.config.trim_min_secs as f64,
                );
                for (item, (ns, ne)) in raw.iter_mut().zip(snapped.into_iter()) {
                    item.1 = ns;
                    item.2 = ne;
                }
            }
        }

        raw.into_iter().map(|(p, s, e, _)| (p, s, e)).collect()
    }

    fn start_stitch(&mut self) {
        if self.stitching {
            return;
        }
        let (Some(ff), Some(fp)) = (self.tools.ffmpeg.clone(), self.tools.ffprobe.clone()) else {
            self.set_status("FFmpeg / ffprobe not found. Configure in Folders & Settings.", true);
            return;
        };
        let segs_raw = self.compute_effective_segments();
        if segs_raw.is_empty() {
            self.set_status("Include at least one clip first.", true);
            return;
        }
        let segments: Vec<ClipSegment> = segs_raw
            .into_iter()
            .map(|(path, trim_start, trim_end)| ClipSegment {
                path,
                trim_start,
                trim_end,
            })
            .collect();

        let encoder = EncoderKind::from_choice(self.config.encoder_choice, self.detected_encoder);
        let in_archive = self.clip_source == ClipSourceMode::Archive;
        let base_label = if in_archive {
            if self.selected_archive_folder == ALL_ARCHIVE_LABEL {
                "archive_clips".to_string()
            } else if self.selected_archive_folder == ARCHIVE_TOP_LEVEL_LABEL {
                "archive".to_string()
            } else {
                self.selected_archive_folder.replace('/', "_")
            }
        } else if self.selected_folder == ALL_CLIPS_LABEL {
            "all_clips".to_string()
        } else if self.selected_folder == TOP_LEVEL_LABEL {
            "clips".to_string()
        } else {
            self.selected_folder.clone()
        };
        let label = if self.config.kill_montage_enabled {
            format!("{base_label}_montage")
        } else {
            base_label
        };

        let kill_montage = self.config.kill_montage_enabled.then(|| KillMontageConfig {
            beats_per_cut: self.config.kill_montage_beats,
            known_bpm: self.music_analysis.as_ref().map(|a| a.bpm),
        });

        let job = StitchJob {
            ffmpeg: ff,
            ffprobe: fp,
            segments,
            clips_root: self.config.clips_dir.clone(),
            output_dir: self.config.output_dir.clone(),
            archive_dir: self.config.archive_dir.clone(),
            output_preset: self.config.output_preset,
            crop_ultrawide_16_9: self.config.crop_ultrawide_16_9,
            encoder,
            transition: self.config.transition,
            transition_dur: self.config.transition_dur as f64,
            outro_secs: self.config.outro_secs,
            mute_game_audio: self.config.mute_game_audio,
            music_path: self.music_path.clone(),
            move_to_archive: effective_move_to_archive(in_archive, self.config.move_to_archive),
            output_label: label,
            render_companion_short: self.config.render_companion_short,
            companion_short_max_secs: self.config.companion_short_max_secs,
            companion_short_ai: self.ai_ready().then(|| CompanionShortAiConfig {
                ollama_url: self.config.ollama_url.clone(),
                ollama_model: self.config.ollama_model.clone(),
                game: self.config.youtube_game.clone(),
                vibe: self.config.ai_vibe_hint.clone(),
            }),
            kill_montage,
            chapter_config: self.config.chapter_config(),
            game_audio_volume: self.config.game_audio_volume,
            music_volume: self.config.music_volume,
            audio_normalize_enabled: self.config.audio_normalize_enabled,
            cancel: Some(Arc::clone(&self.stitch_cancel)),
        };

        self.stitch_cancel = Arc::new(AtomicBool::new(false));
        let mut job = job;
        job.cancel = Some(Arc::clone(&self.stitch_cancel));
        self.stitching = true;
        self.stitch_progress = 0.0;
        self.stitch_status = "Starting stitch...".to_string();
        self.config.save();

        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = run_stitch(&job, |pct, msg| {
                let _ = tx.send(BgEvent::StitchProgress {
                    pct,
                    msg: msg.to_string(),
                });
            });
            match res {
                Ok(sr) => {
                    let _ = tx.send(BgEvent::StitchFinished(Ok((
                        sr.output_path,
                        sr.companion_short_path,
                        sr.archived_count,
                        sr.archive_problems,
                        sr.chapters_text,
                    ))));
                }
                Err(e) => {
                    let _ = tx.send(BgEvent::StitchFinished(Err(e)));
                }
            }
        });
    }

    fn stop_all_previews(&mut self) {
        self.stitcher_player.stop();
        self.my_videos_player.stop();
        self.thumb_player.stop();
        self.shorts.stop_preview();
        self.music.stop_preview();
    }

    fn render_music_tab(&mut self, ui: &mut egui::Ui) {
        let stitcher_total = {
            let segs = self.compute_effective_segments();
            let n = segs.len();
            let raw_sum: f64 = segs.iter().map(|(_, s, e)| (e - s).max(0.0)).sum();
            let xfade_overlap = if self.config.transition.xfade_name().is_some() && n > 1 {
                (n - 1) as f64 * (self.config.transition_dur as f64)
            } else {
                0.0
            };
            let total = (raw_sum - xfade_overlap).max(0.0) + if n > 0 { self.config.outro_secs as f64 } else { 0.0 };
            if n > 0 && total > 0.0 { Some(total) } else { None }
        };
        let (actions, cfg_changed) = self.music.ui(
            ui,
            &self.config.music_dir.clone(),
            self.tools.ffplay.as_deref(),
            self.tools.ffprobe.clone(),
            self.tools.ffmpeg.clone(),
            stitcher_total,
            &mut self.config.music_preview_volume,
            &mut self.config.music_preview_muted,
            &mut self.config.music_curated_only,
        );
        if cfg_changed {
            self.config.save();
        }
        for a in actions {
            match a {
                crate::music_ui::MusicAction::Status(msg, err) => self.set_status(&msg, err),
                crate::music_ui::MusicAction::UseInStitcher { path, analysis } => {
                    self.stitch_music_preview.stop();
                    self.music_path = Some(path.clone());
                    self.music_analysis = None;
                    self.tab = Tab::Stitcher;
                    if let Some(a) = analysis {
                        self.set_status(
                            &format!(
                                "Music set: {} ({:.1} BPM, {} beats)",
                                path.file_name().and_then(|s| s.to_str()).unwrap_or("track"),
                                a.bpm,
                                a.beats.len()
                            ),
                            false,
                        );
                        self.music_analysis = Some(a);
                    } else if let Some(ff) = self.tools.ffmpeg.clone() {
                        self.music_analyzing = true;
                        self.set_status("Music set. Analyzing BPM & beats...", false);
                        let tx = self.tx.clone();
                        let p = path.clone();
                        std::thread::spawn(move || {
                            let res = analyze_music_file(&ff, &p);
                            let _ = tx.send(BgEvent::MusicAnalyzed { path: p, result: res });
                        });
                    } else {
                        self.set_status("Music set.", false);
                    }
                }
                crate::music_ui::MusicAction::UseInShort { path } => {
                    self.stop_all_previews();
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("track")
                        .to_string();
                    self.shorts.set_music(path, &self.config.music_dir);
                    self.tab = Tab::Shorts;
                    self.set_status(&format!("Short music set: {name}"), false);
                }
            }
        }
    }

    fn record_thumb_saved(&mut self, saved_path: PathBuf, bytes: u64) {
        let msg = format!("{} ({})", saved_path.display(), human_size(bytes));
        self.thumb_save_result = Some((true, msg.clone()));
        self.set_status(&format!("Saved thumbnail & synced to YouTube Upload: {msg}"), false);
        self.youtube.set_thumbnail(saved_path.clone());
        self.thumb_last_saved = Some(saved_path);
        self.refresh_compiled();
    }

    fn record_thumb_save_failed(&mut self, err: &str) {
        self.thumb_save_result = Some((false, err.to_string()));
        self.set_status(&format!("Thumbnail save failed: {err}"), true);
    }

    /// Save BOTH the 16:9 main thumbnail and the 9:16 companion Short thumbnail in one action,
    /// reusing the same design/text/style and attaching each to its video on YouTube Upload.
    fn save_paired_thumbnails(&mut self) {
        let Some(src) = self.thumb_src_frame.clone() else {
            self.record_thumb_save_failed("No thumbnail frame is loaded yet.");
            return;
        };
        let Some(main_vid) = self.thumb_video.clone() else {
            self.record_thumb_save_failed("No main video is loaded.");
            return;
        };
        let Some(short_vid) = self.thumb_paired_short.clone() else {
            self.record_thumb_save_failed("No paired companion Short found.");
            return;
        };

        let mut p_main = self.thumb_params.clone();
        p_main.aspect = ThumbAspect::Landscape16x9;
        let img_main = render_thumbnail(&src, &p_main);

        let mut p_short = self.thumb_params.clone();
        p_short.aspect = ThumbAspect::Shorts9x16;
        let img_short = render_thumbnail(&src, &p_short);

        let out_dir = main_vid
            .parent()
            .unwrap_or(&self.config.output_dir)
            .to_path_buf();
        let main_stem = main_vid
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("video");
        let short_stem = short_vid
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("video_short");

        let main_dest = out_dir.join(format!("{main_stem}_thumb.jpg"));
        let short_dest = out_dir.join(format!("{short_stem}_thumb.jpg"));

        match (
            save_thumbnail_jpg_to(&img_main, &main_dest),
            save_thumbnail_jpg_to(&img_short, &short_dest),
        ) {
            (Ok(b1), Ok(b2)) => {
                self.youtube.set_thumbnail(main_dest.clone());
                self.youtube.set_short_thumbnail(short_dest.clone());
                self.thumb_last_saved = Some(main_dest.clone());
                self.thumb_last_saved_short = Some(short_dest.clone());
                let msg = format!(
                    "Saved both thumbnails! Main ({}) + Short ({})",
                    human_size(b1),
                    human_size(b2)
                );
                self.thumb_save_result = Some((true, msg.clone()));
                self.set_status(&msg, false);
                self.refresh_compiled();
            }
            (Err(e), _) => self.record_thumb_save_failed(&format!("Main thumbnail failed: {e}")),
            (_, Err(e)) => self.record_thumb_save_failed(&format!("Short thumbnail failed: {e}")),
        }
    }

    fn save_thumbnail_as(&mut self) {
        let Some(img) = self.thumb_rendered.clone() else {
            self.record_thumb_save_failed("No thumbnail frame is loaded yet.");
            return;
        };
        let stem = self
            .thumb_video
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("thumbnail");
        let picked = rfd::FileDialog::new()
            .set_title("Save thumbnail as")
            .set_directory(&self.config.output_dir)
            .set_file_name(format!("{stem}_thumb.jpg"))
            .add_filter("JPEG image", &["jpg", "jpeg"])
            .save_file();
        let Some(mut dest) = picked else {
            return;
        };
        if dest.extension().is_none() {
            dest.set_extension("jpg");
        }
        match save_thumbnail_jpg_to(&img, &dest) {
            Ok(bytes) => self.record_thumb_saved(dest, bytes),
            Err(e) => self.record_thumb_save_failed(&e),
        }
    }

    fn set_status(&mut self, msg: &str, is_err: bool) {
        self.status_msg = msg.to_string();
        self.status_is_err = is_err;
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BgEvent::EncoderDetected(enc) => {
                    self.detected_encoder = enc;
                }
                BgEvent::ClipProbed { path, info } => {
                    self.probing_paths.remove(&path);
                    if let Some(c) = self.clips.iter_mut().find(|c| c.path == path) {
                        c.duration = Some(info.duration);
                        c.width = Some(info.width);
                        c.height = Some(info.height);
                    }
                    if !self.ultrawide_hint_shown && is_ultrawide(info.width, info.height) {
                        self.ultrawide_hint_shown = true;
                    }
                }
                BgEvent::CompiledProbed {
                    path,
                    info,
                    thumb_rgba,
                } => {
                    self.compiled_probing.remove(&path);
                    if let Some(v) = self.compiled_videos.iter_mut().find(|v| v.path == path) {
                        v.duration = Some(info.duration);
                        v.width = Some(info.width);
                        v.height = Some(info.height);
                    }
                    if let Some(rgba) = thumb_rgba {
                        let tex = rgba_to_tex(ctx, &format!("comp_{}", path.display()), &rgba);
                        self.compiled_thumbs.insert(path, tex);
                    }
                }
                BgEvent::TrimProgress {
                    done,
                    total,
                    path,
                    range,
                } => {
                    if let Some(c) = self.clips.iter_mut().find(|c| c.path == path) {
                        c.trim_range = Some(range);
                    }
                    self.set_status(
                        &format!("Auto-trim scanned {done}/{total} clips..."),
                        false,
                    );
                }
                BgEvent::TrimFinished => {
                    self.trim_scanning = false;
                    self.set_status("Auto-trim scan complete!", false);
                }
                BgEvent::MusicAnalyzed { path, result } => {
                    if self.music_path.as_ref() == Some(&path) {
                        self.music_analyzing = false;
                        match result {
                            Ok(analysis) => {
                                self.set_status(
                                    &format!(
                                        "Music analyzed: {:.1} BPM ({} beats)",
                                        analysis.bpm,
                                        analysis.beats.len()
                                    ),
                                    false,
                                );
                                self.music_analysis = Some(analysis);
                            }
                            Err(e) => {
                                self.set_status(&format!("Music analysis failed: {e}"), true);
                            }
                        }
                    }
                }
                BgEvent::StitchProgress { pct, msg } => {
                    self.stitch_progress = pct;
                    self.stitch_status = msg;
                }
                BgEvent::StitchFinished(res) => {
                    self.stitching = false;
                    match res {
                        Ok((out_path, companion_short, archived, probs, chapters_text)) => {
                            self.stitch_progress = 1.0;
                            let mut msg = format!(
                                "Saved: {}",
                                out_path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("video.mp4")
                            );
                            if let Some(ref sp) = companion_short {
                                msg.push_str(&format!(
                                    " + Short: {}",
                                    sp.file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("short.mp4")
                                ));
                            }
                            if archived > 0 {
                                msg.push_str(&format!(" | Moved {archived} clip(s) to archive"));
                            }
                            if !probs.is_empty() {
                                msg.push_str(&format!(" | Archive warnings: {}", probs.join("; ")));
                            }
                            self.stitch_status = msg.clone();
                            self.set_status(&msg, !probs.is_empty());
                            self.last_output = Some(out_path.clone());
                            self.last_companion_short = companion_short.clone();
                            self.refresh_compiled();
                            if archived > 0 {
                                self.refresh_clips();
                            }
                            // Auto-pipeline: bind freshly exported video (and companion Short if paired) into BOTH Thumbnail Maker & YouTube Upload
                            let title = (!self.ai_title.trim().is_empty()).then(|| self.ai_title.clone());
                            let tags = (!self.ai_tags.trim().is_empty()).then(|| self.ai_tags.clone());
                            let credit = self
                                .music_path
                                .as_ref()
                                .and_then(|mp| crate::music::read_sidecar(mp))
                                .map(|m| m.attribution)
                                .filter(|s| !s.trim().is_empty());
                            self.load_thumbnail_video(out_path.clone());
                            if let Some(short_p) = companion_short {
                                self.youtube.load_paired_videos(out_path, short_p, title, tags, credit);
                            } else {
                                self.youtube.load_video(out_path, false, title, tags, credit);
                            }
                            if !chapters_text.is_empty() {
                                self.youtube.set_chapters(chapters_text);
                            }
                        }
                        Err(e) => {
                            self.stitch_progress = 0.0;
                            self.stitch_status = format!("Error: {e}");
                            self.set_status(&format!("Stitch failed: {e}"), true);
                        }
                    }
                }
                BgEvent::ThumbVideoLoaded { path, info } => {
                    if self.thumb_video.as_ref() == Some(&path) {
                        let aspect = ThumbAspect::for_source(info.width, info.height);
                        if self.thumb_params.aspect != aspect {
                            self.thumb_params.aspect = aspect;
                            self.thumb_dirty = true;
                        }
                        let start_t = (info.duration * 0.25).clamp(0.0, info.duration);
                        self.thumb_time = start_t;
                        self.thumb_player.load(
                            path.clone(),
                            Some(&info),
                            PreviewFraming::Original,
                            &self.tools,
                            self.config.music_preview_volume,
                            self.config.music_preview_muted,
                            false,
                        );
                        self.thumb_player.seek_to(
                            start_t,
                            &self.tools,
                            self.config.music_preview_volume,
                            self.config.music_preview_muted,
                            false,
                        );
                        self.thumb_info = Some(info);
                    }
                }
                BgEvent::ThumbFrameLoaded {
                    path,
                    timestamp,
                    rgba,
                } => {
                    if self.thumb_video.as_ref() == Some(&path) {
                        self.thumb_time = timestamp;
                        self.thumb_src_frame = Some(rgba);
                        self.thumb_loading_frame = false;
                        self.thumb_dirty = true;
                        self.thumb_status = format!("Frame at {}", fmt_ts(timestamp));
                    }
                }
                BgEvent::ThumbSampleLoaded {
                    path,
                    idx,
                    timestamp,
                    rgba,
                } => {
                    if self.thumb_video.as_ref() == Some(&path) && idx < self.thumb_samples.len() {
                        let tex = rgba_to_tex(ctx, &format!("sample_{idx}"), &rgba);
                        self.thumb_samples[idx] = Some((timestamp, tex));
                    }
                }
                BgEvent::Error(e) => {
                    self.thumb_loading_frame = false;
                    self.set_status(&e, true);
                }
                BgEvent::OllamaProbe { models, manual } => {
                    self.ollama_probing = false;
                    match models {
                        Ok(list) => {
                            self.ollama_detected = Some(true);
                            self.ollama_probe_msg = if list.is_empty() {
                                "Ollama detected, but no models installed (run: ollama pull qwen2.5vl:7b)".to_string()
                            } else {
                                format!("Ollama detected: {} model(s)", list.len())
                            };
                            if self.config.ai_enabled && !list.is_empty() {
                                let resolved = crate::ollama::resolve_model(&self.config.ollama_model, &list);
                                if resolved != self.config.ollama_model {
                                    self.config.ollama_model = resolved;
                                    self.config.save();
                                }
                            }
                            self.ollama_models = list;
                        }
                        Err(_) => {
                            self.ollama_detected = Some(false);
                            self.ollama_models.clear();
                            self.ollama_probe_msg = "Ollama not detected".to_string();
                            if self.config.ai_enabled && !manual {
                                self.set_status("Ollama not detected — AI features off", false);
                            }
                        }
                    }
                }
                BgEvent::AiProgress(msg) => {
                    if self.ai_opener_busy {
                        self.ai_opener_status = msg;
                    }
                }
                BgEvent::AiBestFrame { path, result } => {
                    self.ai_thumb_busy = false;
                    self.ai_thumb_started = None;
                    if self.thumb_video.as_ref() != Some(&path) {
                        self.ai_thumb_status.clear();
                    } else {
                        match result {
                            Ok(out) => {
                                self.ai_thumb_err = false;
                                self.ai_thumb_status = if out.reason.is_empty() {
                                    format!("AI picked frame #{} at {}", out.best, fmt_ts(out.timestamp))
                                } else {
                                    format!("AI picked frame #{} at {}: {}", out.best, fmt_ts(out.timestamp), out.reason)
                                };
                                self.request_thumb_frame(out.timestamp);
                            }
                            Err(e) if e == "Cancelled." => {
                                self.ai_thumb_err = false;
                                self.ai_thumb_status = "AI best frame cancelled.".to_string();
                            }
                            Err(e) => {
                                self.ai_thumb_err = true;
                                self.ai_thumb_status = format!("AI best frame failed: {e}");
                            }
                        }
                    }
                }
                BgEvent::AiSuggest { path, result } => {
                    self.ai_thumb_busy = false;
                    self.ai_thumb_started = None;
                    if self.thumb_video.as_ref() == Some(&path) {
                        match result {
                            Ok(sug) => {
                                self.ai_thumb_err = false;
                                self.ai_lines = sug.thumb_lines;
                                self.ai_title = sug.title;
                                self.ai_tags = sug.tags;
                                self.ai_thumb_status = "AI suggestions ready. Click a line to use it as Top Text.".to_string();
                            }
                            Err(e) if e == "Cancelled." => {
                                self.ai_thumb_err = false;
                                self.ai_thumb_status = "AI suggestions cancelled.".to_string();
                            }
                            Err(e) => {
                                self.ai_thumb_err = true;
                                self.ai_thumb_status = format!("AI suggestions failed: {e}");
                            }
                        }
                    }
                }
                BgEvent::ClipThumbLoaded { path, rgba } => {
                    self.clip_thumb_worker_busy = false;
                    self.clip_thumb_pending.remove(&path);
                    if rgba.width() > 1 {
                        let tex = rgba_to_tex(ctx, &format!("clip_thumb_{}", path.display()), &rgba);
                        self.clip_thumbs.insert(path, tex);
                    }
                    self.pump_clip_thumb_worker();
                }
                BgEvent::TransitionPreviewReady(res) => {
                    self.tx_preview_busy = false;
                    match res {
                        Ok(preview_path) => {
                            let vi = VideoInfo {
                                duration: 1.6,
                                width: 480,
                                height: 270,
                                fps: 24.0,
                                has_audio: false,
                            };
                            self.stitcher_player.load(
                                preview_path,
                                Some(&vi),
                                PreviewFraming::Original,
                                &self.tools,
                                self.config.music_preview_volume,
                                true,
                                true,
                            );
                            self.set_status(
                                &format!("Playing {} transition preview", self.config.transition.label()),
                                false,
                            );
                        }
                        Err(e) => {
                            self.set_status(&e, true);
                        }
                    }
                }
                BgEvent::UpdateChecked(info) => {
                    self.available_update = info;
                }
                BgEvent::AiOrder(result) => {
                    self.ai_opener_busy = false;
                    self.ai_opener_started = None;
                    match result {
                        Ok(out) => {
                            let before: Vec<PathBuf> = self.clips.iter().map(|c| c.path.clone()).collect();
                            self.push_clip_order_undo();
                            self.clips = crate::ollama::apply_clip_order(&self.clips, |c| c.path.clone(), &out.candidates, &out.order);
                            let changed = before != self.clips.iter().map(|c| c.path.clone()).collect::<Vec<PathBuf>>();
                            let seq = out.order.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(" > ");
                            let total_inc = self.clips.iter().filter(|c| c.included).count();
                            let extra = if total_inc > out.candidates.len() {
                                format!(" (ordered the first {} included clips; the other {} kept their places)", out.candidates.len(), total_inc - out.candidates.len())
                            } else {
                                String::new()
                            };
                            let fixed = if out.repaired { " (filled in clips the AI skipped)" } else { "" };
                            self.ai_opener_err = false;
                            self.ai_clip_badges.clear();
                            let reason_tip = if out.reason.is_empty() {
                                "Ordered by local AI for hook -> escalation -> finale pacing".to_string()
                            } else {
                                out.reason.clone()
                            };
                            let ordered_paths: Vec<PathBuf> = out
                                .order
                                .iter()
                                .filter_map(|&idx| out.candidates.get(idx).cloned())
                                .collect();
                            for (pos, p) in ordered_paths.iter().enumerate() {
                                let label = if pos == 0 {
                                    "#1 Hook"
                                } else if pos + 1 == ordered_paths.len() && ordered_paths.len() >= 2 {
                                    "Finale"
                                } else {
                                    "AI Pick"
                                };
                                self.ai_clip_badges.insert(p.clone(), (label.to_string(), reason_tip.clone()));
                            }
                            let verb = if changed {
                                format!("AI ordered {} clips (best hook first -> biggest finale)", ordered_paths.len())
                            } else {
                                "AI kept the current order".to_string()
                            };
                            self.ai_opener_status = if out.reason.is_empty() {
                                format!("{verb}: {seq}{extra}{fixed}")
                            } else {
                                format!("{verb} — {}", out.reason)
                            };
                        }
                        Err(e) if e == "Cancelled." => {
                            self.ai_opener_err = false;
                            self.ai_opener_status = "AI clip ordering cancelled.".to_string();
                        }
                        Err(e) => {
                            self.ai_opener_err = true;
                            self.ai_opener_status = format!("AI clip ordering failed: {e}");
                        }
                    }
                }
                BgEvent::AiOpener(result) => {
                    self.ai_opener_busy = false;
                    self.ai_opener_started = None;
                    match result {
                        Ok(out) => {
                            let chosen = out.candidates.get(out.best.saturating_sub(1)).cloned();
                            if let Some(chosen) = chosen {
                                if let Some(pos) = self.clips.iter().position(|c| c.path == chosen) {
                                    let clip = self.clips.remove(pos);
                                    let name = clip.name.clone();
                                    let chosen_path = clip.path.clone();
                                    self.clips.insert(0, clip);
                                    self.ai_clip_badges.clear();
                                    let tip = if out.reason.is_empty() {
                                        "Picked by local AI as strongest opening hook".to_string()
                                    } else {
                                        out.reason.clone()
                                    };
                                    self.ai_clip_badges.insert(chosen_path, ("#1 Hook".to_string(), tip));
                                    self.ai_opener_err = false;
                                    let extra = if out.candidates.len() < self.clips.iter().filter(|c| c.included).count() {
                                        format!(" (checked first {} included clips)", out.candidates.len())
                                    } else {
                                        String::new()
                                    };
                                    self.ai_opener_status = if out.reason.is_empty() {
                                        format!("AI moved '{name}' to #1{extra}")
                                    } else {
                                        format!("AI moved '{name}' to #1{extra}: {}", out.reason)
                                    };
                                } else {
                                    self.ai_opener_err = true;
                                    self.ai_opener_status = "The chosen clip is no longer in the list.".to_string();
                                }
                            }
                        }
                        Err(e) if e == "Cancelled." => {
                            self.ai_opener_err = false;
                            self.ai_opener_status = "AI opener pick cancelled.".to_string();
                        }
                        Err(e) => {
                            self.ai_opener_err = true;
                            self.ai_opener_status = format!("AI opener pick failed: {e}");
                        }
                    }
                }
            }
        }

        if self.thumb_dirty {
            self.thumb_dirty = false;
            if let Some(ref src) = self.thumb_src_frame {
                let rendered = render_thumbnail(src, &self.thumb_params);
                let tex = rgba_to_tex(ctx, "thumb_preview", &rendered);
                self.thumb_rendered = Some(rendered);
                self.thumb_preview_tex = Some(tex);
            }
        }
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar")
            .frame(
                egui::Frame::new()
                    .fill(crate::theme::BG_ELEVATED)
                    .stroke(egui::Stroke::new(1.0, crate::theme::BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(ref logo) = self.logo_tex {
                    ui.image((logo.id(), Vec2::new(26.0, 26.0)));
                }
                ui.label(
                    RichText::new("CLIPFARM")
                        .size(19.0)
                        .strong()
                        .color(ACCENT),
                );
                pill(ui, "STUDIO", ACCENT);
                ui.add_space(6.0);

                for (t, label) in [
                    (Tab::Stitcher, "Clip Stitcher"),
                    (Tab::Shorts, "Shorts Remix"),
                    (Tab::Music, "Music Library"),
                    (Tab::MyVideos, "My Videos"),
                    (Tab::Thumbnail, "Thumbnails"),
                    (Tab::YouTube, "YouTube Upload"),
                ] {
                    if nav_tab(ui, self.tab == t, label).clicked() && self.tab != t {
                        self.stop_all_previews();
                        self.tab = t;
                        if matches!(t, Tab::MyVideos | Tab::YouTube) {
                            self.refresh_compiled();
                        }
                        if t == Tab::Shorts {
                            self.shorts.refresh_music_tracks(&self.config.music_dir, true);
                        }
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let settings_btn = if self.show_settings {
                        egui::Button::new(RichText::new("Close Settings").strong().color(Color32::BLACK))
                            .fill(ACCENT)
                    } else {
                        egui::Button::new("Settings")
                    };
                    if ui.add(settings_btn).clicked() {
                        self.show_settings = !self.show_settings;
                    }
                    if self.ai_on() {
                        if self.ai_ready() {
                            let model = self.ai_model();
                            pill(ui, "Ollama Online", COLOR_AI)
                                .on_hover_text(format!("Local Ollama server is reachable (model: {model})"));
                        } else {
                            if self.ollama_installed && ui.small_button("Start Ollama").on_hover_text("Launch your installed Ollama app").clicked() {
                                match crate::ollama::launch_ollama_app() {
                                    Ok(()) => {
                                        self.set_status("Starting Ollama... probing connection.", false);
                                        self.probe_ollama(true);
                                    }
                                    Err(e) => self.set_status(&e, true),
                                }
                            }
                            pill(ui, "Ollama Offline", COLOR_ERR)
                                .on_hover_text("Ollama is not running. AI actions are disabled until Ollama starts.");
                        }
                    }
                    pill(ui, &format!("GPU: {}", self.detected_encoder.display_label()), COLOR_OK);
                });
            });

            if let Some(upd) = self.available_update.clone() {
                if !self.update_dismissed {
                    ui.add_space(4.0);
                    banner_frame(COLOR_INFO).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            pill(ui, "UPDATE AVAILABLE", COLOR_INFO);
                            ui.label(
                                RichText::new(format!(
                                    "{} is available (you have v{}).",
                                    upd.title,
                                    env!("CARGO_PKG_VERSION")
                                ))
                                .size(12.0)
                                .strong()
                                .color(TEXT_MAIN),
                            );
                            if ui.small_button("Open Release Page").clicked() {
                                crate::youtube::open_url_in_browser(&upd.release_url);
                            }
                            if ui.small_button("Dismiss").clicked() {
                                self.update_dismissed = true;
                            }
                        });
                    });
                }
            }

            if !self.tools.ready() {
                egui::Frame::new()
                    .fill(Color32::from_rgb(70, 30, 30))
                    .inner_margin(8.0)
                    .corner_radius(4.0)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new("FFmpeg / ffprobe not found on PATH.")
                                    .strong()
                                    .color(COLOR_ERR),
                            );
                            ui.label("Install with: winget install Gyan.FFmpeg  — or locate ffmpeg.exe:");
                            if ui.button("Locate ffmpeg.exe...").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .set_title("Locate ffmpeg executable")
                                    .add_filter("Executable", &["exe"])
                                    .pick_file()
                                {
                                    self.config.ffmpeg_path = Some(p);
                                    self.config.save();
                                    self.rediscover_tools();
                                    self.refresh_clips();
                                    self.refresh_compiled();
                                }
                            }
                        });
                    });
                ui.add_space(4.0);
            }

            if self.show_settings {
                egui::Frame::new()
                    .fill(PANEL_DARK)
                    .inner_margin(8.0)
                    .corner_radius(4.0)
                    .show(ui, |ui| {
                        egui::Grid::new("settings_grid")
                            .num_columns(3)
                            .spacing([8.0, 6.0])
                            .show(ui, |ui| {
                                ui.label("Clips Folder:");
                                ui.label(
                                    RichText::new(self.config.clips_dir.display().to_string())
                                        .monospace(),
                                );
                                if ui.button("Browse...").clicked() {
                                    if let Some(d) = rfd::FileDialog::new()
                                        .set_directory(&self.config.clips_dir)
                                        .pick_folder()
                                    {
                                        self.config.clips_dir = d;
                                        self.config.save();
                                        self.refresh_clips();
                                    }
                                }
                                ui.end_row();

                                ui.label("Output Folder:");
                                ui.label(
                                    RichText::new(self.config.output_dir.display().to_string())
                                        .monospace(),
                                );
                                if ui.button("Browse...").clicked() {
                                    if let Some(d) = rfd::FileDialog::new()
                                        .set_directory(&self.config.output_dir)
                                        .pick_folder()
                                    {
                                        self.config.output_dir = d;
                                        self.config.save();
                                        self.refresh_compiled();
                                    }
                                }
                                ui.end_row();

                                ui.label("Archive Folder:");
                                ui.label(
                                    RichText::new(self.config.archive_dir.display().to_string())
                                        .monospace(),
                                );
                                if ui.button("Browse...").clicked() {
                                    if let Some(d) = rfd::FileDialog::new()
                                        .set_directory(&self.config.archive_dir)
                                        .pick_folder()
                                    {
                                        self.config.archive_dir = d;
                                        self.config.save();
                                    }
                                }
                                ui.end_row();

                                ui.label("Music Folder:");
                                ui.label(
                                    RichText::new(self.config.music_dir.display().to_string())
                                        .monospace(),
                                );
                                if ui.button("Browse...").clicked() {
                                    if let Some(d) = rfd::FileDialog::new()
                                        .set_directory(&self.config.music_dir)
                                        .pick_folder()
                                    {
                                        self.config.music_dir = d;
                                        self.config.save();
                                        self.music.library_dir_scanned = None;
                                        self.refresh_clips();
                                    }
                                }
                                ui.end_row();

                                ui.label("FFmpeg:");
                                ui.label(
                                    RichText::new(
                                        self.tools
                                            .ffmpeg
                                            .as_ref()
                                            .map(|p| p.display().to_string())
                                            .unwrap_or_else(|| "Not found".to_string()),
                                    )
                                    .monospace()
                                    .color(if self.tools.ffmpeg.is_some() {
                                        COLOR_OK
                                    } else {
                                        COLOR_ERR
                                    }),
                                );
                                if ui.button("Locate ffmpeg.exe...").clicked() {
                                    if let Some(p) = rfd::FileDialog::new()
                                        .set_title("Locate ffmpeg executable")
                                        .add_filter("Executable", &["exe"])
                                        .pick_file()
                                    {
                                        self.config.ffmpeg_path = Some(p);
                                        self.config.save();
                                        self.rediscover_tools();
                                    }
                                }
                                ui.end_row();

                                // Startup Update Check
                                ui.label("Updates:");
                                if ui
                                    .checkbox(
                                        &mut self.config.check_updates_on_startup,
                                        "Check GitHub for newer ClipFarm releases on startup",
                                    )
                                    .on_hover_text("Quietly checks Duceowen/ClipFarm releases in the background. Never auto-downloads.")
                                    .changed()
                                {
                                    self.config.save();
                                }
                                ui.end_row();

                                // Optional local AI (Ollama)
                                ui.label("Local AI:");
                                let mut ai_changed = false;
                                ui.horizontal(|ui| {
                                    if ui
                                        .checkbox(&mut self.config.ai_enabled, "Enable Local AI (Ollama)")
                                        .on_hover_text("Optional. Uses a local Ollama server for AI frame/title/opener picks. Leave off if you don't use Ollama.")
                                        .changed()
                                    {
                                        ai_changed = true;
                                        if self.config.ai_enabled {
                                            self.probe_ollama(true);
                                        }
                                    }
                                    match self.ollama_detected {
                                        Some(true) => {
                                            ui.label(RichText::new("●").color(COLOR_OK));
                                            ui.label(RichText::new(&self.ollama_probe_msg).size(12.0).color(COLOR_OK));
                                        }
                                        Some(false) => {
                                            ui.label(RichText::new("●").color(COLOR_ERR));
                                            ui.label(RichText::new("Ollama offline").size(12.0).color(COLOR_ERR));
                                            if self.ollama_installed && ui.small_button("Start Ollama").clicked() {
                                                match crate::ollama::launch_ollama_app() {
                                                    Ok(()) => {
                                                        self.set_status("Starting Ollama...", false);
                                                        self.probe_ollama(true);
                                                    }
                                                    Err(e) => self.set_status(&e, true),
                                                }
                                            }
                                        }
                                        None => {
                                            ui.label(RichText::new("checking...").size(12.0).color(TEXT_MUTED));
                                        }
                                    }
                                });
                                if ai_changed {
                                    self.config.save();
                                }
                                ui.end_row();

                                if self.config.ai_enabled {
                                    ui.label("Ollama URL:");
                                    let url_edit = ui.add(
                                        egui::TextEdit::singleline(&mut self.config.ollama_url)
                                            .desired_width(320.0)
                                            .hint_text(crate::ollama::DEFAULT_OLLAMA_URL),
                                    );
                                    if url_edit.lost_focus() {
                                        self.config.save();
                                        self.probe_ollama(true);
                                    }
                                    ui.end_row();

                                    ui.label("Ollama Model:");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.config.ollama_model)
                                                .desired_width(200.0)
                                                .hint_text(crate::ollama::DEFAULT_OLLAMA_MODEL),
                                        )
                                        .lost_focus()
                                        .then(|| self.config.save());
                                        if !self.ollama_models.is_empty() {
                                            let mut chosen: Option<String> = None;
                                            egui::ComboBox::from_id_salt("ollama_model_combo")
                                                .selected_text(self.config.ollama_model.clone())
                                                .width(200.0)
                                                .show_ui(ui, |ui| {
                                                    for m in &self.ollama_models {
                                                        if ui
                                                            .selectable_label(&self.config.ollama_model == m, m)
                                                            .clicked()
                                                        {
                                                            chosen = Some(m.clone());
                                                        }
                                                    }
                                                });
                                            if let Some(m) = chosen {
                                                self.config.ollama_model = m;
                                                self.config.save();
                                            }
                                        }
                                    });
                                    if ui
                                        .add_enabled(!self.ollama_probing, egui::Button::new("Refresh Models"))
                                        .clicked()
                                    {
                                        self.probe_ollama(true);
                                    }
                                    ui.end_row();

                                    ui.label("");
                                    ui.label(
                                        RichText::new("Tip: On 16 GB GPUs, qwen3-vl:8b or gemma4:12b give sharper scene & HUD reading (default: qwen2.5vl:7b).")
                                            .size(11.0)
                                            .color(TEXT_MUTED),
                                    );
                                    ui.label("");
                                    ui.end_row();

                                    ui.label("Channel / Vibe hint:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.config.ai_vibe_hint)
                                            .desired_width(420.0)
                                            .hint_text("optional, e.g. fast-paced gaming highlights, funny hype hooks"),
                                    )
                                    .on_hover_text("Optional. Tell the AI your game, channel style or tone so its picks and text suggestions match.")
                                    .lost_focus()
                                    .then(|| self.config.save());
                                    ui.end_row();

                                    ui.label("");
                                    ui.label(
                                        RichText::new(
                                            "AI runs locally through Ollama. If Ollama isn't running, AI buttons just show a short status.",
                                        )
                                        .size(11.0)
                                        .color(TEXT_MUTED),
                                    );
                                    ui.label("");
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(4.0);
            }
        });
    }

    fn render_ai_thumb_controls(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.label(RichText::new("Local AI (Ollama)").strong().color(ACCENT));
            let ready = !self.ai_thumb_busy && self.thumb_video.is_some();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new("AI Pick Best Frame"))
                    .on_hover_text("Scans the whole video for peak-action moments (explosions, combat) and jumps to the best thumbnail frame")
                    .clicked()
                {
                    self.start_ai_best_frame();
                }
                if ui
                    .add_enabled(ready && self.thumb_src_frame.is_some(), egui::Button::new("AI Suggest Text & Title"))
                    .on_hover_text("Suggests thumbnail text, a YouTube title and tags from the current frame")
                    .clicked()
                {
                    self.start_ai_suggest();
                }
                if self.ai_thumb_busy {
                    if ui.button("Cancel").clicked() {
                        self.ai_thumb_cancel.store(true, Ordering::Relaxed);
                        self.ai_thumb_status = "Cancelling...".to_string();
                    }
                }
            });
            if self.ai_thumb_busy {
                ui.add_space(4.0);
                studio_progress_bar(
                    ui,
                    "ai_thumb_progress",
                    None,
                    if self.ai_thumb_status.is_empty() {
                        "Asking local AI..."
                    } else {
                        &self.ai_thumb_status
                    },
                    &Self::ai_elapsed_label(self.ai_thumb_started),
                );
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new("Vibe hint:").size(12.0).color(TEXT_MUTED));
                ui.add(
                    egui::TextEdit::singleline(&mut self.config.ai_vibe_hint)
                        .desired_width(ui.available_width().max(160.0))
                        .hint_text("optional, e.g. fast-paced gaming highlights, funny hype hooks"),
                )
                .on_hover_text("Optional. Steers the AI's tone, game and style. Saved in Folders & Settings.")
                .lost_focus()
                .then(|| self.config.save());
            });
            if self.ollama_detected == Some(false) && !self.ai_thumb_busy {
                ui.label(RichText::new("Ollama not detected — start Ollama to use AI.").size(11.0).color(TEXT_MUTED));
            }
            if !self.ai_thumb_status.is_empty() {
                ui.label(
                    RichText::new(&self.ai_thumb_status)
                        .size(12.0)
                        .color(if self.ai_thumb_err { COLOR_ERR } else { COLOR_OK }),
                );
            }
            if !self.ai_lines.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("Thumbnail text ideas (click to use):").size(12.0).color(TEXT_MUTED));
                ui.horizontal_wrapped(|ui| {
                    for line in self.ai_lines.clone() {
                        if ui.button(&line).clicked() {
                            self.thumb_params.top_text = line;
                            self.thumb_dirty = true;
                        }
                    }
                });
            }
            if !self.ai_title.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("YouTube title:").size(12.0).color(TEXT_MUTED));
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&self.ai_title).color(Color32::WHITE));
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(self.ai_title.clone());
                        self.ai_thumb_status = "Title copied to clipboard.".to_string();
                        self.ai_thumb_err = false;
                    }
                });
            }
            if !self.ai_tags.is_empty() {
                ui.label(RichText::new("YouTube tags:").size(12.0).color(TEXT_MUTED));
                ui.label(RichText::new(&self.ai_tags).size(12.0).color(Color32::WHITE));
                if ui.small_button("Copy Tags").clicked() {
                    ui.ctx().copy_text(self.ai_tags.clone());
                    self.ai_thumb_status = "Tags copied to clipboard.".to_string();
                    self.ai_thumb_err = false;
                }
            }
        });
        ui.add_space(8.0);
    }

    fn render_stitcher_tab(&mut self, ui: &mut egui::Ui) {
        // Right side panel for Auto-trim, Transitions, Music & Export
        egui::SidePanel::right("stitch_controls")
            .resizable(true)
            .default_width(340.0)
            .min_width(300.0)
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical()
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .id_salt("stitcher_right_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                    // 0. Setup Presets (Built-in & User-Saved — never stores credentials)
                    card_frame().show(ui, |ui| {
                        ui.label(RichText::new("Setup Presets").strong().color(ACCENT));
                        ui.add_space(3.0);
                        let built_ins = crate::presets::built_in_presets();
                        let selected_display = if self.selected_preset_name.is_empty() {
                            "Load a preset...".to_string()
                        } else {
                            self.selected_preset_name.clone()
                        };
                        let mut apply_preset: Option<crate::presets::SetupPreset> = None;
                        egui::ComboBox::from_id_salt("setup_presets_combo")
                            .selected_text(selected_display)
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                ui.label(RichText::new("Built-in").size(11.0).strong().color(TEXT_MUTED));
                                for p in &built_ins {
                                    if ui.selectable_label(self.selected_preset_name == p.name, &p.name).clicked() {
                                        apply_preset = Some(p.clone());
                                    }
                                }
                                if !self.config.saved_presets.is_empty() {
                                    ui.separator();
                                    ui.label(RichText::new("My Presets").size(11.0).strong().color(TEXT_MUTED));
                                    for p in &self.config.saved_presets {
                                        if ui.selectable_label(self.selected_preset_name == p.name, &p.name).clicked() {
                                            apply_preset = Some(p.clone());
                                        }
                                    }
                                }
                            });
                        if let Some(preset) = apply_preset {
                            preset.apply_to_config(&mut self.config);
                            self.config.save();
                            self.selected_preset_name = preset.name.clone();
                            self.set_status(&format!("Loaded preset: {}", preset.name), false);
                        }

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.preset_name_input)
                                    .desired_width(155.0)
                                    .hint_text("New preset name..."),
                            );
                            if ui.add(secondary_button("Save")).clicked() {
                                let name = self.preset_name_input.trim().to_string();
                                let cfg_snap = self.config.clone();
                                match crate::presets::save_user_preset(&mut self.config.saved_presets, &name, &cfg_snap) {
                                    Ok(()) => {
                                        self.selected_preset_name = name.clone();
                                        self.preset_name_input.clear();
                                        self.config.save();
                                        self.set_status(&format!("Saved preset: {name}"), false);
                                    }
                                    Err(e) => self.set_status(&e, true),
                                }
                            }
                        });

                        let is_user_preset = self
                            .config
                            .saved_presets
                            .iter()
                            .any(|p| p.name.eq_ignore_ascii_case(&self.selected_preset_name));
                        if is_user_preset {
                            ui.horizontal_wrapped(|ui| {
                                if self.preset_rename_target.is_some() {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.preset_rename_input)
                                            .desired_width(130.0)
                                            .hint_text("New name..."),
                                    );
                                    if ui.small_button("OK").clicked() {
                                        if let Some(old_n) = self.preset_rename_target.take() {
                                            let new_n = self.preset_rename_input.trim().to_string();
                                            match crate::presets::rename_user_preset(
                                                &mut self.config.saved_presets,
                                                &old_n,
                                                &new_n,
                                            ) {
                                                Ok(()) => {
                                                    self.selected_preset_name = new_n.clone();
                                                    self.config.save();
                                                    self.set_status(&format!("Renamed preset to {new_n}"), false);
                                                }
                                                Err(e) => self.set_status(&e, true),
                                            }
                                        }
                                    }
                                    if ui.small_button("Cancel").clicked() {
                                        self.preset_rename_target = None;
                                    }
                                } else {
                                    if ui.small_button("Rename").clicked() {
                                        self.preset_rename_target = Some(self.selected_preset_name.clone());
                                        self.preset_rename_input = self.selected_preset_name.clone();
                                    }
                                    if ui.small_button("Delete").clicked() {
                                        let del = self.selected_preset_name.clone();
                                        if crate::presets::delete_user_preset(&mut self.config.saved_presets, &del) {
                                            self.selected_preset_name.clear();
                                            self.config.save();
                                            self.set_status(&format!("Deleted preset: {del}"), false);
                                        }
                                    }
                                }
                            });
                        }
                    });

                    ui.add_space(6.0);

                    // 1. Auto-Trim Dead Space (honest label: audio/motion analysis, no AI needed)
                    card_frame().show(ui, |ui| {
                        ui.label(RichText::new("Auto-Trim Dead Space").strong().color(ACCENT));
                        ui.label(
                            RichText::new("Uses audio & motion analysis (no AI required).")
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                        ui.horizontal(|ui| {
                            if ui
                                .checkbox(&mut self.config.auto_trim_enabled, "Enable auto-trim")
                                .changed()
                            {
                                self.config.save();
                            }
                            let scan_btn = ui.add_enabled(
                                !self.trim_scanning && !self.stitching,
                                egui::Button::new(if self.trim_scanning {
                                    "Scanning..."
                                } else {
                                    "Scan Clips"
                                }),
                            );
                            if scan_btn.clicked() {
                                self.start_trim_scan();
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Padding (s):");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut self.config.trim_pad_secs)
                                        .range(0.0..=2.0)
                                        .speed(0.05),
                                )
                                .changed()
                            {
                                self.config.save();
                            }
                            ui.label("Min kept (s):");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut self.config.trim_min_secs)
                                        .range(1.0..=10.0)
                                        .speed(0.1),
                                )
                                .changed()
                            {
                                self.config.save();
                            }
                        });
                        if self.ai_on() {
                            let ai_ok = self.ai_ready();
                            let resp = ui.add_enabled(
                                ai_ok,
                                egui::Checkbox::new(
                                    &mut self.config.auto_trim_ai_refine,
                                    "AI-assisted trim refinement (uses Ollama)",
                                ),
                            );
                            if resp.changed() {
                                self.config.save();
                            }
                            if !ai_ok {
                                resp.on_disabled_hover_text("Ollama is offline. Standard audio/motion auto-trim still works.");
                            }
                        }
                    });

                    ui.add_space(6.0);

                    // 2. Transitions (grouped FFmpeg xfade presets + live preview)
                    card_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Transitions").strong().color(ACCENT));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let prev_btn = ui.add_enabled(
                                    !self.tx_preview_busy && self.tools.ready(),
                                    secondary_button(if self.tx_preview_busy { "Rendering..." } else { "Preview" }),
                                );
                                if prev_btn.on_hover_text("Render a quick 1.3s preview of this transition").clicked() {
                                    self.start_transition_preview();
                                }
                            });
                        });
                        egui::ComboBox::from_id_salt("transition_combo")
                            .selected_text(format!(
                                "{} ({})",
                                self.config.transition.label(),
                                self.config.transition.group().label()
                            ))
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                for grp in crate::config::TransitionGroup::ALL {
                                    ui.label(RichText::new(grp.label()).size(11.0).strong().color(ACCENT));
                                    for p in TransitionPreset::ALL.iter().copied().filter(|t| t.group() == grp) {
                                        if ui
                                            .selectable_value(
                                                &mut self.config.transition,
                                                p,
                                                p.label(),
                                            )
                                            .changed()
                                        {
                                            self.config.save();
                                        }
                                    }
                                    ui.separator();
                                }
                            });
                        if self.config.transition != TransitionPreset::InstantCut {
                            ui.horizontal(|ui| {
                                ui.label("Duration:");
                                if ui
                                    .add(
                                        egui::Slider::new(&mut self.config.transition_dur, 0.2..=1.0)
                                            .suffix("s")
                                            .fixed_decimals(2),
                                    )
                                    .changed()
                                {
                                    self.config.save();
                                }
                            });
                        }
                    });

                    ui.add_space(6.0);

                    // 3. Music & Beat-Sync
                    ui.group(|ui| {
                        ui.label(RichText::new("Music & Beat-Sync").strong().color(ACCENT));
                        ui.horizontal_wrapped(|ui| {
                            let find_btn = egui::Button::new(
                                RichText::new("Find Music ->").strong().color(ACCENT),
                            );
                            if ui
                                .add(find_btn)
                                .on_hover_text("Open Music Library to search, preview, and pick a track for Clip Stitcher")
                                .clicked()
                            {
                                self.stop_all_previews();
                                self.music.pick_target = Some(MusicPickTarget::Stitcher);
                                self.tab = Tab::Music;
                            }
                            if ui.button("Browse...").clicked() {
                                self.pick_music();
                            }
                            if self.music_path.is_some() && ui.small_button("Clear").clicked() {
                                self.stitch_music_preview.stop();
                                self.music_path = None;
                                self.music_analysis = None;
                                self.config.snap_to_beats = false;
                                self.config.save();
                            }
                        });
                        if let Some(ref mp) = self.music_path.clone() {
                            let fname = mp
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("music");
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(fname).strong());
                                let key = mp.to_string_lossy().to_string();
                                let _ = self.stitch_music_preview.playing();
                                if let Some(err) = self.stitch_music_preview.take_error() {
                                    self.set_status(&err, true);
                                }
                                if self.stitch_music_preview.is_active() {
                                    ui.ctx()
                                        .request_repaint_after(std::time::Duration::from_millis(250));
                                }
                                let playing = self.stitch_music_preview.playing().as_deref() == Some(key.as_str());
                                if ui.small_button(if playing { "Stop" } else { "Preview" }).clicked() {
                                    if playing {
                                        self.stitch_music_preview.stop();
                                    } else if let Some(fp) = self.tools.ffplay.as_deref() {
                                        let eff = if self.config.music_preview_muted {
                                            0
                                        } else {
                                            self.config.music_preview_volume
                                        };
                                        if let Err(e) = self.stitch_music_preview.play_with_volume(fp, &key, eff, 0.0) {
                                            self.set_status(&format!("Preview failed: {e}"), true);
                                        }
                                    } else {
                                        self.set_status("ffplay not found for music preview.", true);
                                    }
                                }
                            });
                            if self.music_analyzing {
                                ui.label(RichText::new("Analyzing BPM & beats...").color(TEXT_MUTED));
                            } else if let Some(ref ba) = self.music_analysis {
                                ui.label(
                                    RichText::new(format!(
                                        "Detected: {:.1} BPM  |  {} beats",
                                        ba.bpm,
                                        ba.beats.len()
                                    ))
                                    .color(COLOR_OK),
                                );
                                if ui
                                    .checkbox(
                                        &mut self.config.snap_to_beats,
                                        "Snap cuts to music beats",
                                    )
                                    .changed()
                                {
                                    self.config.save();
                                }
                            }
                        } else {
                            ui.label(RichText::new("No background music selected.").color(TEXT_MUTED));
                        }

                        ui.separator();
                        if ui
                            .checkbox(
                                &mut self.config.kill_montage_enabled,
                                RichText::new("Beat-Synced Kill Montage").strong(),
                            )
                            .on_hover_text("Extracts the peak kill/explosion moment from each included clip and hard-cuts directly on your music track's BPM beat grid")
                            .changed()
                        {
                            self.config.save();
                        }
                        if self.config.kill_montage_enabled {
                            ui.label(RichText::new("Beats per Kill:").size(11.5).color(TEXT_MUTED));
                            ui.horizontal_wrapped(|ui| {
                                for (beats, label) in [
                                    (4u32, "4 beats (fast)"),
                                    (8u32, "8 beats (punchy)"),
                                    (16u32, "16 beats (cinematic)"),
                                ] {
                                    let sel = self.config.kill_montage_beats == beats;
                                    if ui.selectable_label(sel, label).clicked() {
                                        self.config.kill_montage_beats = beats;
                                        self.config.save();
                                    }
                                }
                            });
                            let n_inc = self.clips.iter().filter(|c| c.included).count();
                            let bpm = self.music_analysis.as_ref().map(|a| a.bpm);
                            let win = compute_beat_window_secs(bpm, self.config.kill_montage_beats);
                            let est_total = win * (n_inc as f64);
                            if let Some(b) = bpm {
                                ui.label(
                                    RichText::new(format!(
                                        "{:.0} BPM · {} beats = {:.2}s per kill · ~{} total",
                                        b,
                                        self.config.kill_montage_beats,
                                        win,
                                        fmt_total_dur(est_total)
                                    ))
                                    .size(11.5)
                                    .color(COLOR_OK),
                                );
                            } else if self.music_path.is_some() && self.music_analyzing {
                                ui.label(
                                    RichText::new("Detecting BPM... (auto-syncs on export)")
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                            } else {
                                ui.label(
                                    RichText::new(format!(
                                        "Fallback: {:.2}s per kill · ~{} total (pick music for exact BPM sync)",
                                        win,
                                        fmt_total_dur(est_total)
                                    ))
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                                );
                            }
                            ui.label(
                                RichText::new("Uses crisp hard cuts right on the beat.")
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                        }
                    });

                    ui.add_space(6.0);

                    // 4. Export Options
                    ui.group(|ui| {
                        ui.label(RichText::new("Export Settings").strong().color(ACCENT));
                        ui.label("Output Preset:");
                        egui::ComboBox::from_id_salt("preset_combo")
                            .selected_text(self.config.output_preset.label())
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                for p in OutputPreset::ALL {
                                    if ui
                                        .selectable_value(
                                            &mut self.config.output_preset,
                                            p,
                                            p.label(),
                                        )
                                        .changed()
                                    {
                                        self.config.save();
                                    }
                                }
                            });

                        if ui
                            .checkbox(
                                &mut self.config.crop_ultrawide_16_9,
                                "Crop ultrawide (>16:9) to 16:9",
                            )
                            .changed()
                        {
                            self.config.save();
                        }
                        if self.ultrawide_hint_shown && !self.config.crop_ultrawide_16_9 {
                            ui.label(
                                RichText::new("Tip: Ultrawide clips detected — enable above for 16:9 YouTube.")
                                    .size(11.0)
                                    .color(ACCENT),
                            );
                        }

                        ui.label("Encoder:");
                        let enc_label = if self.config.encoder_choice == EncoderChoice::Auto {
                            format!("Auto ({})", self.detected_encoder.display_label())
                        } else {
                            self.config.encoder_choice.label().to_string()
                        };
                        egui::ComboBox::from_id_salt("encoder_combo")
                            .selected_text(enc_label)
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                for e in EncoderChoice::ALL {
                                    if ui
                                        .selectable_value(
                                            &mut self.config.encoder_choice,
                                            e,
                                            e.label(),
                                        )
                                        .changed()
                                    {
                                        self.config.save();
                                    }
                                }
                            });

                        ui.horizontal(|ui| {
                            ui.label("Black screen outro (s):");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut self.config.outro_secs)
                                        .range(0..=60),
                                )
                                .changed()
                            {
                                self.config.save();
                            }
                        });

                        if ui
                            .checkbox(&mut self.config.mute_game_audio, "Mute game audio")
                            .changed()
                        {
                            self.config.save();
                        }
                        if ui
                            .checkbox(
                                &mut self.config.audio_normalize_enabled,
                                "Audio Leveling (-14 LUFS + Limiter)",
                            )
                            .on_hover_text("Normalizes final mix loudness around -14 LUFS with a true-peak limiter for main video, companion Short, and Shorts Remix.")
                            .changed()
                        {
                            self.config.save();
                        }
                        ui.horizontal(|ui| {
                            ui.label("Game Vol:");
                            let mut gv = (self.config.game_audio_volume * 100.0).round();
                            if ui
                                .add_enabled(
                                    !self.config.mute_game_audio,
                                    egui::Slider::new(&mut gv, 0.0..=150.0)
                                        .suffix("%")
                                        .fixed_decimals(0),
                                )
                                .changed()
                            {
                                self.config.game_audio_volume = (gv / 100.0).clamp(0.0, 1.5);
                                self.config.save();
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Music Vol:");
                            let mut mv = (self.config.music_volume * 100.0).round();
                            if ui
                                .add(
                                    egui::Slider::new(&mut mv, 0.0..=100.0)
                                        .suffix("%")
                                        .fixed_decimals(0),
                                )
                                .changed()
                            {
                                self.config.music_volume = (mv / 100.0).clamp(0.0, 1.0);
                                self.config.save();
                            }
                        });
                        if self.clip_source == ClipSourceMode::Archive {
                            let mut disabled_val = false;
                            ui.add_enabled(
                                false,
                                egui::Checkbox::new(
                                    &mut disabled_val,
                                    "Move used clips to archive after stitching",
                                ),
                            );
                            ui.label(
                                RichText::new("Archive mode — original clips stay untouched")
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                        } else if ui
                            .checkbox(
                                &mut self.config.move_to_archive,
                                "Move used clips to archive after stitching",
                            )
                            .changed()
                        {
                            self.config.save();
                        }
                        ui.separator();
                        if ui
                            .checkbox(
                                &mut self.config.render_companion_short,
                                "Also render companion Short (9:16)",
                            )
                            .on_hover_text("Renders a companion 1080x1920 Short directly from raw clips with clean game audio + the same music track, ordered differently for Shorts pacing")
                            .changed()
                        {
                            self.config.save();
                        }
                        if self.config.render_companion_short {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Short max length (s):").size(11.5).color(TEXT_MUTED));
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut self.config.companion_short_max_secs)
                                            .range(15..=180),
                                    )
                                    .changed()
                                {
                                    self.config.save();
                                }
                            });
                            let note = if self.ai_on() {
                                "Uses local AI for hook-first Short order, sharing the same music track."
                            } else {
                                "Uses distinct hook-first clip order directly from raw clips + shared music."
                            };
                            ui.label(RichText::new(note).size(11.0).color(TEXT_MUTED));
                        }
                    });

                    ui.add_space(8.0);

                    // Compact Auto YouTube Chapters preview & controls
                    card_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            step_header(ui, 4, "Auto Chapters", "Clickable YouTube timestamps");
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let preview_clips: Vec<(PathBuf, f64)> = self
                                    .clips
                                    .iter()
                                    .filter(|c| c.included)
                                    .map(|c| {
                                        let dur = if self.config.kill_montage_enabled {
                                            let bpm = self.music_analysis.as_ref().map(|a| a.bpm);
                                            crate::stitch::compute_beat_window_secs(bpm, self.config.kill_montage_beats)
                                        } else if self.config.auto_trim_enabled {
                                            c.trim_range
                                                .map(|(s, e)| (e - s).max(0.2))
                                                .or(c.duration)
                                                .unwrap_or(10.0)
                                        } else {
                                            c.duration.unwrap_or(10.0)
                                        };
                                        (c.path.clone(), dur)
                                    })
                                    .collect();
                                let use_xfade = !self.config.kill_montage_enabled
                                    && self.config.transition.xfade_name().is_some();
                                let (ch_entries, ch_total) = crate::chapters::compute_chapter_timestamps(
                                    &preview_clips,
                                    use_xfade,
                                    self.config.transition_dur as f64,
                                    &self.config.chapter_config(),
                                );
                                let ch_text = crate::chapters::format_chapters_text(&ch_entries, ch_total);
                                if !ch_text.is_empty() && ui.small_button("Copy Chapters").clicked() {
                                    ui.ctx().copy_text(ch_text);
                                    self.set_status("Copied YouTube chapters to clipboard.", false);
                                }
                            });
                        });
                        ui.add_space(4.0);
                        egui::ComboBox::from_id_salt("chapter_naming_mode_combo")
                            .selected_text(self.config.chapter_naming_mode.label())
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                for m in crate::chapters::ChapterNamingMode::ALL {
                                    if ui
                                        .selectable_value(&mut self.config.chapter_naming_mode, m, m.label())
                                        .changed()
                                    {
                                        self.config.save();
                                    }
                                }
                            });
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Prefix:").size(11.5).color(TEXT_MUTED));
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.config.chapter_prefix)
                                        .desired_width(110.0)
                                        .hint_text("optional, e.g. CMDR"),
                                )
                                .changed()
                            {
                                self.config.save();
                            }
                            let is_cmdr = self.config.chapter_prefix.trim().eq_ignore_ascii_case("CMDR");
                            let chip = egui::Button::new(
                                RichText::new("CMDR ")
                                    .size(11.0)
                                    .color(if is_cmdr { Color32::BLACK } else { TEXT_MAIN }),
                            )
                            .fill(if is_cmdr { ACCENT } else { crate::theme::CARD_BG_ALT });
                            if ui
                                .add(chip)
                                .on_hover_text("Toggle 'CMDR ' prefix before each chapter name")
                                .clicked()
                            {
                                self.config.chapter_prefix = if is_cmdr {
                                    String::new()
                                } else {
                                    "CMDR ".to_string()
                                };
                                self.config.save();
                            }
                        });
                        if ui
                            .checkbox(
                                &mut self.config.chapter_include_location,
                                "Include location in parentheses",
                            )
                            .changed()
                        {
                            self.config.save();
                        }

                        // Live preview of generated chapters
                        let preview_clips: Vec<(PathBuf, f64)> = self
                            .clips
                            .iter()
                            .filter(|c| c.included)
                            .map(|c| {
                                let dur = if self.config.kill_montage_enabled {
                                    let bpm = self.music_analysis.as_ref().map(|a| a.bpm);
                                    crate::stitch::compute_beat_window_secs(bpm, self.config.kill_montage_beats)
                                } else if self.config.auto_trim_enabled {
                                    c.trim_range
                                        .map(|(s, e)| (e - s).max(0.2))
                                        .or(c.duration)
                                        .unwrap_or(10.0)
                                } else {
                                    c.duration.unwrap_or(10.0)
                                };
                                (c.path.clone(), dur)
                            })
                            .collect();
                        let use_xfade = !self.config.kill_montage_enabled
                            && self.config.transition.xfade_name().is_some();
                        let (ch_entries, ch_total) = crate::chapters::compute_chapter_timestamps(
                            &preview_clips,
                            use_xfade,
                            self.config.transition_dur as f64,
                            &self.config.chapter_config(),
                        );
                        if !ch_entries.is_empty() {
                            let ch_text = crate::chapters::format_chapters_text(&ch_entries, ch_total);
                            ui.add_space(4.0);
                            egui::ScrollArea::vertical()
                                .id_salt("stitcher_chapters_preview")
                                .max_height(84.0)
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(&ch_text)
                                            .size(11.0)
                                            .monospace()
                                            .color(TEXT_MAIN),
                                    );
                                });
                            if crate::chapters::has_short_chapter_gap(&ch_entries, ch_total) {
                                ui.label(
                                    RichText::new(
                                        "Clips under 10s won't show YouTube scrub-bar chapters, but every timestamp in the description is still clickable.",
                                    )
                                    .size(10.5)
                                    .color(TEXT_MUTED),
                                );
                            }
                        }
                    });

                    ui.add_space(10.0);

                    // Stitch button + progress
                    let stitch_btn = primary_cta(
                        if self.stitching { "EXPORTING..." } else { "EXPORT VIDEO" },
                        ui.available_width(),
                    );

                    if ui
                        .add_enabled(!self.stitching && self.tools.ready(), stitch_btn)
                        .clicked()
                    {
                        self.start_stitch();
                    }

                    if self.stitching || self.stitch_progress > 0.0 {
                        ui.add_space(8.0);
                        let pct = (self.stitch_progress.clamp(0.0, 1.0) * 100.0).round() as u32;
                        let stage = if self.stitch_status.is_empty() {
                            "Encoding video..."
                        } else {
                            &self.stitch_status
                        };
                        studio_progress_bar(
                            ui,
                            "stitch_export_progress",
                            Some(self.stitch_progress),
                            stage,
                            &format!("{pct}%"),
                        );
                        if self.stitching {
                            ui.add_space(4.0);
                            if ui
                                .add(danger_button("Cancel Render"))
                                .on_hover_text("Immediately stops FFmpeg, removes partial output, and keeps all clips unarchived.")
                                .clicked()
                            {
                                self.stitch_cancel.store(true, Ordering::Relaxed);
                                self.stitch_status = "Cancelling render...".to_string();
                            }
                        }
                    } else if !self.stitch_status.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(&self.stitch_status).size(12.0).color(TEXT_MUTED));
                    }

                    ui.add_space(8.0);
                    let mut stitch_upload_req: Option<(PathBuf, bool)> = None;
                    let mut stitch_thumb_req: Option<PathBuf> = None;
                    if let Some(ref last) = self.last_output.clone() {
                        banner_frame(COLOR_OK).show(ui, |ui| {
                            ui.label(
                                RichText::new("Ready — synced to Thumbnail Maker & YouTube Upload")
                                    .size(11.5)
                                    .strong()
                                    .color(COLOR_OK),
                            );
                            ui.add_space(4.0);
                            let has_pair = self.last_companion_short.is_some();
                            ui.horizontal_wrapped(|ui| {
                                let thumb_label = if has_pair {
                                    "Make Thumbnails (Main + Short) ->"
                                } else {
                                    "Open in Thumbnail Maker ->"
                                };
                                let thumb_btn = egui::Button::new(
                                    RichText::new(thumb_label)
                                        .strong()
                                        .color(Color32::BLACK),
                                )
                                .fill(ACCENT);
                                if ui.add(thumb_btn).clicked() {
                                    stitch_thumb_req = Some(last.clone());
                                }
                                let yt_label = if has_pair {
                                    "Upload Both to YouTube ->"
                                } else {
                                    "Open in YouTube Upload ->"
                                };
                                if ui.button(yt_label).clicked() {
                                    stitch_upload_req = Some((last.clone(), false));
                                }
                                if ui.small_button("Reveal").clicked() {
                                    reveal_file_in_explorer(last);
                                }
                            });
                            if let Some(ref sp) = self.last_companion_short.clone() {
                                ui.add_space(4.0);
                                ui.separator();
                                ui.horizontal_wrapped(|ui| {
                                    pill(ui, "COMPANION SHORT", COLOR_INFO);
                                    if ui.small_button("Short -> Thumbnail").clicked() {
                                        stitch_thumb_req = Some(sp.clone());
                                    }
                                    if ui.small_button("Short -> YouTube").clicked() {
                                        stitch_upload_req = Some((sp.clone(), true));
                                    }
                                    if ui.small_button("Reveal Short").clicked() {
                                        reveal_file_in_explorer(sp);
                                    }
                                });
                            }
                        });
                        ui.add_space(4.0);
                    }
                    if ui.button("Open Output Folder").clicked() {
                        open_folder_in_explorer(&self.config.output_dir);
                    }
                    if let Some(p) = stitch_thumb_req {
                        self.stop_all_previews();
                        self.tab = Tab::Thumbnail;
                        if self.thumb_video.as_ref() != Some(&p) {
                            self.load_thumbnail_video(p);
                        }
                    }
                    if let Some((p, is_short)) = stitch_upload_req {
                        let title = (!is_short && !self.ai_title.trim().is_empty())
                            .then(|| self.ai_title.clone());
                        let tags = (!self.ai_tags.trim().is_empty()).then(|| self.ai_tags.clone());
                        let credit = self
                            .music_path
                            .as_ref()
                            .and_then(|mp| crate::music::read_sidecar(mp))
                            .map(|m| m.attribution)
                            .filter(|s| !s.trim().is_empty());
                        self.open_in_youtube_upload(p, is_short, title, tags, credit);
                    }
                });
            });

        // Main left panel: Folder selector + Clip list
        egui::CentralPanel::default().show_inside(ui, |ui| {
            // Top controls row: Source toggle (Active Clips | Archive (_used)) + folder selector
            ui.horizontal_wrapped(|ui| {
                let mut source_changed = false;
                let active_sel = self.clip_source == ClipSourceMode::Active;
                if ui
                    .selectable_label(active_sel, RichText::new("Active Clips").strong())
                    .on_hover_text("Load clips from your active OBS / clips folder")
                    .clicked()
                    && !active_sel
                {
                    self.clip_source = ClipSourceMode::Active;
                    source_changed = true;
                }
                let arch_label = if self.archive_clip_count > 0 {
                    format!("Archive (_used) · {}", self.archive_clip_count)
                } else {
                    "Archive (_used)".to_string()
                };
                let arch_sel = self.clip_source == ClipSourceMode::Archive;
                if ui
                    .selectable_label(arch_sel, RichText::new(&arch_label).strong())
                    .on_hover_text("Load all previously used clips from _used (including subfolders) in one click")
                    .clicked()
                    && !arch_sel
                {
                    self.clip_source = ClipSourceMode::Archive;
                    self.selected_archive_folder = ALL_ARCHIVE_LABEL.to_string();
                    source_changed = true;
                }
                if source_changed {
                    self.refresh_clips();
                }

                ui.separator();

                match self.clip_source {
                    ClipSourceMode::Active => {
                        if !self.subfolders.is_empty() {
                            ui.label("Folder:");
                            let mut folder_changed = false;
                            egui::ComboBox::from_id_salt("folder_combo")
                                .selected_text(&self.selected_folder)
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_value(
                                            &mut self.selected_folder,
                                            ALL_CLIPS_LABEL.to_string(),
                                            ALL_CLIPS_LABEL,
                                        )
                                        .changed()
                                    {
                                        folder_changed = true;
                                    }
                                    if ui
                                        .selectable_value(
                                            &mut self.selected_folder,
                                            TOP_LEVEL_LABEL.to_string(),
                                            TOP_LEVEL_LABEL,
                                        )
                                        .changed()
                                    {
                                        folder_changed = true;
                                    }
                                    ui.separator();
                                    for sub in &self.subfolders {
                                        if ui
                                            .selectable_value(
                                                &mut self.selected_folder,
                                                sub.clone(),
                                                sub,
                                            )
                                            .changed()
                                        {
                                            folder_changed = true;
                                        }
                                    }
                                });
                            if folder_changed {
                                self.refresh_clips();
                            }
                        } else {
                            ui.label(
                                RichText::new(format!("Clips: {}", self.config.clips_dir.display()))
                                    .color(TEXT_MUTED),
                            );
                        }
                    }
                    ClipSourceMode::Archive => {
                        ui.label("Archive:");
                        let mut arch_folder_changed = false;
                        egui::ComboBox::from_id_salt("archive_folder_combo")
                            .selected_text(&self.selected_archive_folder)
                            .width(200.0)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_value(
                                        &mut self.selected_archive_folder,
                                        ALL_ARCHIVE_LABEL.to_string(),
                                        ALL_ARCHIVE_LABEL,
                                    )
                                    .changed()
                                {
                                    arch_folder_changed = true;
                                }
                                if ui
                                    .selectable_value(
                                        &mut self.selected_archive_folder,
                                        ARCHIVE_TOP_LEVEL_LABEL.to_string(),
                                        ARCHIVE_TOP_LEVEL_LABEL,
                                    )
                                    .changed()
                                {
                                    arch_folder_changed = true;
                                }
                                if !self.archive_subfolders.is_empty() {
                                    ui.separator();
                                    for sub in &self.archive_subfolders {
                                        if ui
                                            .selectable_value(
                                                &mut self.selected_archive_folder,
                                                sub.clone(),
                                                sub,
                                            )
                                            .changed()
                                        {
                                            arch_folder_changed = true;
                                        }
                                    }
                                }
                            });
                        if arch_folder_changed {
                            self.refresh_clips();
                        }
                    }
                }

                if ui.button("Refresh").clicked() {
                    self.refresh_clips();
                }
                if ui.button("Add Clips...").clicked() {
                    if let Some(files) = rfd::FileDialog::new()
                        .set_title("Add video clips")
                        .set_directory(&self.config.clips_dir)
                        .add_filter("Video files", &["mp4", "mkv", "mov"])
                        .pick_files()
                    {
                        for p in files {
                            if !self.clips.iter().any(|c| c.path == p) {
                                let meta = std::fs::metadata(&p).ok();
                                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                                let mtime = meta
                                    .and_then(|m| m.modified().ok())
                                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                                let name = p
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("clip.mp4")
                                    .to_string();
                                self.clips.push(ClipEntry {
                                    path: p,
                                    name,
                                    subfolder: String::new(),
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
                        self.spawn_clip_probes();
                    }
                }
            });

            ui.add_space(4.0);

            // Bulk & Auto-order row
            let segs = self.compute_effective_segments();
            let included_count = segs.len();
            let total_secs: f64 = if self.config.kill_montage_enabled {
                let win = compute_beat_window_secs(
                    self.music_analysis.as_ref().map(|a| a.bpm),
                    self.config.kill_montage_beats,
                );
                win * (included_count as f64) + if included_count > 0 { self.config.outro_secs as f64 } else { 0.0 }
            } else {
                let raw_sum: f64 = segs.iter().map(|(_, s, e)| (e - s).max(0.0)).sum();
                let xfade_overlap = if self.config.transition.xfade_name().is_some() && included_count > 1 {
                    (included_count - 1) as f64 * (self.config.transition_dur as f64)
                } else {
                    0.0
                };
                (raw_sum - xfade_overlap).max(0.0) + if included_count > 0 { self.config.outro_secs as f64 } else { 0.0 }
            };

            // Step 1/2: Ordering & AI Card
            card_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    step_header(ui, 1, "Clips & Order", "");
                    pill(
                        ui,
                        &format!("{included_count}/{} included", self.clips.len()),
                        COLOR_INFO,
                    );
                    pill(ui, &format!("Est. {}", fmt_total_dur(total_secs)), ACCENT);
                    if self.clip_source == ClipSourceMode::Archive {
                        pill(ui, "Archive mode — original clips stay untouched", TEXT_MUTED);
                    }
                    if self.config.kill_montage_enabled {
                        pill(ui, "KILL MONTAGE", COLOR_WARN);
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Select All").clicked() {
                        for c in &mut self.clips {
                            c.included = true;
                        }
                    }
                    if ui.button("Clear Selection").clicked() {
                        for c in &mut self.clips {
                            c.included = false;
                        }
                    }
                    if ui.button("Shuffle").clicked() {
                        apply_auto_order(&mut self.clips, AutoOrderPreset::Shuffle);
                        self.ai_clip_badges.clear();
                        self.ai_opener_status.clear();
                        self.set_status("Shuffled clips", false);
                    }
                    ui.separator();
                    ui.menu_button("Sort Order v", |ui| {
                        for preset in AutoOrderPreset::ALL {
                            if ui.button(preset.label()).clicked() {
                                self.push_clip_order_undo();
                                apply_auto_order(&mut self.clips, preset);
                                self.ai_clip_badges.clear();
                                self.ai_opener_status.clear();
                                self.set_status(&format!("Sorted: {}", preset.label()), false);
                                ui.close_menu();
                            }
                        }
                    })
                    .response
                    .on_hover_text("Reorder clips by date, length, shuffle, or action flow");

                    if ui
                        .add_enabled(!self.clip_order_undo.is_empty(), secondary_button("Undo Sort"))
                        .on_hover_text("Undo the last clip reorder or AI sort (Ctrl+Z)")
                        .clicked()
                    {
                        self.undo_clip_order();
                    }

                    if self.ai_on() {
                        ui.separator();
                        let ai_ok = self.ai_ready();
                        pill(
                            ui,
                            if ai_ok { "LOCAL AI" } else { "OLLAMA OFFLINE" },
                            if ai_ok { COLOR_AI } else { COLOR_ERR },
                        );
                        let n_inc = self.clips.iter().filter(|c| c.included).count();
                        if ui
                            .add_enabled(
                                ai_ok && !self.ai_opener_busy && !self.stitching && n_inc >= 2,
                                egui::Button::new(if self.ai_opener_busy { "AI thinking..." } else { "AI Pick #1 Hook" }),
                            )
                            .on_hover_text("Inspects up to 8 included clips and moves the strongest opener hook to #1")
                            .on_disabled_hover_text("Ollama is not running. Start Ollama to use AI sorting.")
                            .clicked()
                        {
                            self.start_ai_opener();
                        }
                        if ui
                            .add_enabled(
                                ai_ok && !self.ai_opener_busy && !self.stitching && n_inc >= 2,
                                egui::Button::new("AI Order All"),
                            )
                            .on_hover_text("Arranges included clips into a montage arc: best opener -> rising action -> biggest finale")
                            .on_disabled_hover_text("Ollama is not running. Start Ollama to use AI sorting.")
                            .clicked()
                        {
                            self.start_ai_order();
                        }
                        if self.ai_opener_busy {
                            if ui.button("Cancel").clicked() {
                                self.ai_opener_cancel.store(true, Ordering::Relaxed);
                                self.ai_opener_status = "Cancelling...".to_string();
                            }
                        }
                    }
                });
                if self.ai_opener_busy {
                    ui.add_space(4.0);
                    studio_progress_bar(
                        ui,
                        "ai_opener_progress",
                        None,
                        if self.ai_opener_status.is_empty() {
                            "AI analyzing clips..."
                        } else {
                            &self.ai_opener_status
                        },
                        &Self::ai_elapsed_label(self.ai_opener_started),
                    );
                }

                if self.ai_on() && !self.ai_opener_status.is_empty() {
                    ui.add_space(6.0);
                    banner_frame(if self.ai_opener_err { COLOR_ERR } else { COLOR_OK }).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(&self.ai_opener_status)
                                    .size(12.0)
                                    .color(if self.ai_opener_err { COLOR_ERR } else { COLOR_OK }),
                            );
                            if ui.small_button("Dismiss").clicked() {
                                self.ai_opener_status.clear();
                            }
                        });
                    });
                }
            });

            // Inline playable preview drawer when user clicks Play on a clip
            if let Some(src_path) = self.stitcher_player.source().map(|p| p.to_path_buf()) {
                ui.add_space(6.0);
                card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        pill(ui, "LIVE PREVIEW", ACCENT);
                        ui.label(
                            RichText::new(
                                src_path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("clip"),
                            )
                            .strong()
                            .color(TEXT_MAIN),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Close Preview").clicked() {
                                self.stitcher_player.clear();
                            }
                        });
                    });
                    ui.add_space(4.0);
                    let w = ui.available_width().min(520.0).max(280.0);
                    let h = (w * 9.0 / 16.0).min(240.0);
                    let pctx = ui.ctx().clone();
                    self.stitcher_player.ui(
                        ui,
                        &pctx,
                        &self.tools,
                        self.config.music_preview_volume,
                        self.config.music_preview_muted,
                        Vec2::new(w, h),
                        false,
                    );
                });
            }

            ui.add_space(6.0);

            // Scrollable clip list
            let mut move_up: Option<usize> = None;
            let mut move_down: Option<usize> = None;
            let mut drag_reorder: Option<(usize, usize)> = None;
            let mut play_clip: Option<(PathBuf, Option<VideoInfo>)> = None;
            let mut thumb_path: Option<PathBuf> = None;
            let auto_trim_on = self.config.auto_trim_enabled;
            let badges = self.ai_clip_badges.clone();
            let thumb_ids: HashMap<PathBuf, egui::TextureId> = self
                .clip_thumbs
                .iter()
                .map(|(k, v)| (k.clone(), v.id()))
                .collect();

            let clip_scroll_out = egui::ScrollArea::vertical()
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .id_salt("stitcher_clip_list_scroll")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                if self.clips.is_empty() {
                    ui.add_space(20.0);
                    ui.label(
                        RichText::new("No video clips found in this folder. Use 'Settings' or 'Add Clips...'.")
                            .color(TEXT_MUTED),
                    );
                }

                let count = self.clips.len();
                for idx in 0..count {
                    let clip = &mut self.clips[idx];
                    let is_dragged = self.dragging_clip_idx == Some(idx);
                    let row_resp = row_frame(is_dragged).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let handle = ui.add(
                                egui::Label::new(RichText::new("::").strong().color(TEXT_MUTED))
                                    .sense(egui::Sense::drag()),
                            )
                            .on_hover_text("Drag to reorder clips");
                            if handle.drag_started() {
                                self.dragging_clip_idx = Some(idx);
                            }
                            ui.checkbox(&mut clip.included, "");
                            if let Some(&tid) = thumb_ids.get(&clip.path) {
                                ui.image((tid, Vec2::new(64.0, 36.0)));
                            } else {
                                let (r, _) = ui.allocate_exact_size(Vec2::new(64.0, 36.0), egui::Sense::hover());
                                ui.painter().rect_filled(r, egui::CornerRadius::same(4), crate::theme::BG_OBSIDIAN);
                            }
                            ui.label(
                                RichText::new(format!("#{}", idx + 1))
                                    .size(11.0)
                                    .monospace()
                                    .color(TEXT_MUTED),
                            );

                            if ui
                                .add_enabled(idx > 0, egui::Button::new("^").small())
                                .on_hover_text("Move Up")
                                .clicked()
                            {
                                move_up = Some(idx);
                            }
                            if ui
                                .add_enabled(idx + 1 < count, egui::Button::new("v").small())
                                .on_hover_text("Move Down")
                                .clicked()
                            {
                                move_down = Some(idx);
                            }

                            if let Some((badge, tip)) = badges.get(&clip.path) {
                                let bcol = match badge.as_str() {
                                    "#1 Hook" => COLOR_WARN,
                                    "Finale" => COLOR_AI,
                                    _ => COLOR_OK,
                                };
                                pill(ui, badge, bcol).on_hover_text(tip);
                            }

                            let name_color = if clip.included { TEXT_MAIN } else { TEXT_MUTED };
                            ui.label(RichText::new(&clip.name).strong().color(name_color));

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("Thumb").clicked() {
                                        thumb_path = Some(clip.path.clone());
                                    }
                                    if ui
                                        .small_button("Play")
                                        .on_hover_text("Play this clip inside ClipFarm")
                                        .clicked()
                                    {
                                        let vi = clip.duration.map(|d| VideoInfo {
                                            duration: d,
                                            width: clip.width.unwrap_or(1920),
                                            height: clip.height.unwrap_or(1080),
                                            fps: 30.0,
                                            has_audio: true,
                                        });
                                        play_clip = Some((clip.path.clone(), vi));
                                    }
                                    ui.label(
                                        RichText::new(human_size(clip.size))
                                            .size(11.0)
                                            .color(TEXT_MUTED),
                                    );
                                    let dur_str = match (clip.duration, clip.trim_range) {
                                        (Some(orig), Some((s, e))) if auto_trim_on => {
                                            format!("{} -> {}", fmt_dur(orig), fmt_dur(e - s))
                                        }
                                        (Some(orig), _) => fmt_dur(orig),
                                        (None, _) => "...".to_string(),
                                    };
                                    pill(
                                        ui,
                                        &dur_str,
                                        if auto_trim_on && clip.trim_range.is_some() {
                                            COLOR_OK
                                        } else {
                                            COLOR_INFO
                                        },
                                    );
                                },
                            );
                        });
                    });
                    if let Some(src_idx) = self.dragging_clip_idx {
                        if src_idx != idx && row_resp.response.hovered() {
                            ui.painter().hline(
                                row_resp.response.rect.x_range(),
                                row_resp.response.rect.top(),
                                egui::Stroke::new(2.0, ACCENT),
                            );
                            if ui.input(|i| i.pointer.any_released()) {
                                drag_reorder = Some((src_idx, idx));
                            }
                        }
                    }
                    ui.add_space(2.0);
                }
            });
            draw_scroll_overflow_cue(ui, &clip_scroll_out);
            if ui.input(|i| i.pointer.any_released()) {
                self.dragging_clip_idx = None;
            }
            if let Some((from, to)) = drag_reorder {
                if from < self.clips.len() && to < self.clips.len() && from != to {
                    self.push_clip_order_undo();
                    let item = self.clips.remove(from);
                    self.clips.insert(to, item);
                    self.set_status("Reordered clip.", false);
                }
            }

            if let Some(i) = move_up {
                self.push_clip_order_undo();
                self.clips.swap(i, i - 1);
            }
            if let Some(i) = move_down {
                self.push_clip_order_undo();
                self.clips.swap(i, i + 1);
            }
            if let Some((p, vi)) = play_clip {
                self.stitcher_player.load(
                    p,
                    vi.as_ref(),
                    PreviewFraming::Original,
                    &self.tools,
                    self.config.music_preview_volume,
                    self.config.music_preview_muted,
                    true,
                );
            }
            if let Some(p) = thumb_path {
                self.stop_all_previews();
                self.open_in_thumbnail_maker(p);
            }
        });
    }

    fn render_my_videos_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "Output Folder: {}",
                    self.config.output_dir.display()
                ))
                .strong(),
            );
            if ui.button("Refresh").clicked() {
                self.refresh_compiled();
            }
            if ui.button("Browse Any Video...").clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Open any video for Thumbnail Maker")
                    .set_directory(&self.config.output_dir)
                    .add_filter("Video files", &["mp4", "mkv", "mov"])
                    .pick_file()
                {
                    self.open_in_thumbnail_maker(p);
                }
            }
            if ui.button("Open Output Folder").clicked() {
                open_folder_in_explorer(&self.config.output_dir);
            }
        });
        ui.separator();

        let mut play_path: Option<PathBuf> = None;
        let mut make_thumb_path: Option<PathBuf> = None;
        let mut reveal_path: Option<PathBuf> = None;
        let mut make_short_path: Option<PathBuf> = None;
        let mut upload_yt_path: Option<PathBuf> = None;

        if let Some(src_path) = self.my_videos_player.source().map(|p| p.to_path_buf()) {
            card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    pill(ui, "LIVE PREVIEW", ACCENT);
                    ui.label(
                        RichText::new(
                            src_path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("video"),
                        )
                        .strong()
                        .color(TEXT_MAIN),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Close Preview").clicked() {
                            self.my_videos_player.clear();
                        }
                        if ui.small_button("External Player").clicked() {
                            let _ = play_video(self.tools.ffplay.as_deref(), &src_path);
                        }
                    });
                });
                ui.add_space(4.0);
                let w = ui.available_width().min(600.0).max(320.0);
                let h = (w * 9.0 / 16.0).min(280.0);
                let pctx = ui.ctx().clone();
                self.my_videos_player.ui(
                    ui,
                    &pctx,
                    &self.tools,
                    self.config.music_preview_volume,
                    self.config.music_preview_muted,
                    Vec2::new(w, h),
                    false,
                );
            });
            ui.add_space(6.0);
        }

            // Saved thumbnail JPGs in the output folder
            ui.add_space(10.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Saved Thumbnails ({}) in {}",
                        self.saved_thumbs.len(),
                        self.config.output_dir.display()
                    ))
                    .size(15.0)
                    .strong()
                    .color(ACCENT),
                );
            });
            if self.saved_thumbs.is_empty() {
                ui.label(
                    RichText::new("No saved thumbnails yet. Use the Thumbnail Maker tab and click SAVE THUMBNAIL.")
                        .color(TEXT_MUTED),
                );
            }
            let mut open_img: Option<PathBuf> = None;
            let mut reveal_img: Option<PathBuf> = None;
            let saved_list = self.saved_thumbs.clone();
            egui::ScrollArea::horizontal()
                .id_salt("saved_thumbs_row")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for t in &saved_list {
                            if !self.saved_thumb_tex.contains_key(&t.path) {
                                if let Ok(img) = image::open(&t.path) {
                                    let rgba = img.to_rgba8();
                                    let tex = rgba_to_tex(ui.ctx(), &format!("saved_{}", t.path.display()), &rgba);
                                    self.saved_thumb_tex.insert(t.path.clone(), tex);
                                }
                            }
                            egui::Frame::new()
                                .fill(PANEL_DARK)
                                .inner_margin(6.0)
                                .corner_radius(4.0)
                                .show(ui, |ui| {
                                    ui.vertical(|ui| {
                                        if let Some(tex) = self.saved_thumb_tex.get(&t.path) {
                                            let r = ui.add(egui::Image::new((tex.id(), Vec2::new(192.0, 108.0))).sense(egui::Sense::click()));
                                            if r.on_hover_text("Click to open").clicked() {
                                                open_img = Some(t.path.clone());
                                            }
                                        }
                                        ui.label(RichText::new(&t.name).size(11.0));
                                        ui.label(
                                            RichText::new(format!("{}  |  {}", human_size(t.size), fmt_mtime(t.mtime)))
                                                .size(10.0)
                                                .color(TEXT_MUTED),
                                        );
                                        ui.horizontal(|ui| {
                                            if ui.small_button("Open").clicked() {
                                                open_img = Some(t.path.clone());
                                            }
                                            if ui.small_button("Show in Explorer").clicked() {
                                                reveal_img = Some(t.path.clone());
                                            }
                                        });
                                    });
                                });
                        }
                    });
                });
            if let Some(p) = open_img {
                open_with_default(&p);
            }
            if let Some(p) = reveal_img {
                reveal_file_in_explorer(&p);
            }

        ui.add_space(8.0);
        ui.separator();

        egui::ScrollArea::vertical()
            .id_salt("videos_tab_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
            if self.compiled_videos.is_empty() {
                ui.add_space(20.0);
                ui.label(
                    RichText::new("No compiled videos found yet. Stitch a video or click 'Browse Any Video...' to make a thumbnail.")
                        .color(TEXT_MUTED),
                );
                return;
            }

            for v in &self.compiled_videos {
                egui::Frame::new()
                    .fill(PANEL_DARK)
                    .inner_margin(8.0)
                    .corner_radius(5.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(tex) = self.compiled_thumbs.get(&v.path) {
                                ui.image((tex.id(), Vec2::new(160.0, 90.0)));
                            } else {
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::new(160.0, 90.0), egui::Sense::hover());
                                ui.painter().rect_filled(rect, 3.0, BG_DARK);
                                ui.painter().text(
                                    rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "Loading...",
                                    egui::FontId::proportional(12.0),
                                    TEXT_MUTED,
                                );
                            }

                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&v.name).size(15.0).strong());
                                let res_str = match (v.width, v.height) {
                                    (Some(w), Some(h)) if w > 0 => format!("{w}x{h}"),
                                    _ => "...".to_string(),
                                };
                                let dur_str = v
                                    .duration
                                    .map(fmt_dur)
                                    .unwrap_or_else(|| "...".to_string());
                                ui.label(
                                    RichText::new(format!(
                                        "Duration: {dur_str}  |  Resolution: {res_str}  |  Size: {}  |  Modified: {}",
                                        human_size(v.size),
                                        fmt_mtime(v.mtime)
                                    ))
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                                );
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    if ui.button("Play").clicked() {
                                        play_path = Some(v.path.clone());
                                    }
                                    let thumb_btn = egui::Button::new(
                                        RichText::new("Make Thumbnail").strong().color(Color32::BLACK),
                                    )
                                    .fill(ACCENT);
                                    if ui.add(thumb_btn).clicked() {
                                        make_thumb_path = Some(v.path.clone());
                                    }
                                    let short_btn = egui::Button::new(RichText::new("Make Short").strong());
                                    if ui.add(short_btn).on_hover_text("Remix this video into a vertical YouTube Short").clicked() {
                                        make_short_path = Some(v.path.clone());
                                    }
                                    if ui
                                        .button("Upload to YouTube")
                                        .on_hover_text("Send this video to YouTube Studio Upload")
                                        .clicked()
                                    {
                                        upload_yt_path = Some(v.path.clone());
                                    }
                                    if ui.button("Show in Explorer").clicked() {
                                        reveal_path = Some(v.path.clone());
                                    }
                                });
                            });
                        });
                    });
                ui.add_space(6.0);
            }
        });

        if let Some(p) = play_path {
            let vi = self.compiled_videos.iter().find(|v| v.path == p).and_then(|v| {
                v.duration.map(|d| VideoInfo {
                    duration: d,
                    width: v.width.unwrap_or(1920),
                    height: v.height.unwrap_or(1080),
                    fps: 30.0,
                    has_audio: true,
                })
            });
            self.my_videos_player.load(
                p,
                vi.as_ref(),
                PreviewFraming::Original,
                &self.tools,
                self.config.music_preview_volume,
                self.config.music_preview_muted,
                true,
            );
        }
        if let Some(p) = make_thumb_path {
            self.stop_all_previews();
            self.open_in_thumbnail_maker(p);
        }
        if let Some(p) = reveal_path {
            reveal_file_in_explorer(&p);
        }
        if let Some(p) = make_short_path {
            self.stop_all_previews();
            self.shorts.load_and_scan(p);
            self.tab = Tab::Shorts;
        }
        if let Some(p) = upload_yt_path {
            self.open_in_youtube_upload(p, false, None, None, None);
        }
    }

    fn render_shorts_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let ai_on = self.ai_on();
        let model = self.ai_model();
        let actions = self.shorts.ui(
            ui,
            ctx,
            &self.tools.clone(),
            &self.config.clone(),
            self.detected_encoder,
            ai_on,
            model,
            self.config.music_preview_volume,
            self.config.music_preview_muted,
        );
        for a in actions {
            match a {
                crate::shorts_ui::ShortsAction::Status(m, e) => self.set_status(&m, e),
                crate::shorts_ui::ShortsAction::MakeThumbnail(p) => {
                    self.stop_all_previews();
                    self.open_in_thumbnail_maker(p);
                }
                crate::shorts_ui::ShortsAction::UploadToYouTube { path, music_credit } => {
                    self.open_in_youtube_upload(path, true, None, None, music_credit);
                }
                crate::shorts_ui::ShortsAction::Saved { path, music_credit } => {
                    self.refresh_compiled();
                    self.load_thumbnail_video(path.clone());
                    self.youtube.load_video(path.clone(), true, None, None, music_credit);
                    self.set_status(
                        &format!(
                            "Short saved & synced to Thumbnail Maker + YouTube Upload: {}",
                            path.display()
                        ),
                        false,
                    );
                }
                crate::shorts_ui::ShortsAction::FindMusic => {
                    self.stop_all_previews();
                    self.music.pick_target = Some(MusicPickTarget::Shorts);
                    self.tab = Tab::Music;
                }
            }
        }
    }

    fn render_youtube_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let actions = self.youtube.ui(
            ui,
            ctx,
            &mut self.config,
            &self.compiled_videos,
            &self.saved_thumbs,
        );
        for a in actions {
            match a {
                crate::youtube_ui::YouTubeAction::Status(m, e) => self.set_status(&m, e),
                crate::youtube_ui::YouTubeAction::ConfigChanged => {}
            }
        }
    }

    fn render_thumbnail_tab(&mut self, ui: &mut egui::Ui) {
        // Right controls panel
        egui::SidePanel::right("thumb_controls")
            .resizable(true)
            .default_width(330.0)
            .min_width(290.0)
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical()
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .id_salt("thumb_controls_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                    if self.ai_on() {
                        self.render_ai_thumb_controls(ui);
                    }
                    ui.label(RichText::new("Thumbnail Canvas").strong().color(ACCENT));
                    ui.horizontal_wrapped(|ui| {
                        for aspect in [ThumbAspect::Landscape16x9, ThumbAspect::Shorts9x16] {
                            if ui
                                .selectable_label(self.thumb_params.aspect == aspect, aspect.label())
                                .clicked()
                                && self.thumb_params.aspect != aspect
                            {
                                self.thumb_params.aspect = aspect;
                                self.thumb_dirty = true;
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.label(RichText::new("Thumbnail Text & Style").strong().color(ACCENT));
                    ui.add_space(4.0);

                    ui.label("Top Text:");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.thumb_params.top_text)
                                .desired_width(f32::INFINITY)
                                .hint_text("e.g. CLUTCH VICTORY"),
                        )
                        .changed()
                    {
                        self.thumb_dirty = true;
                    }

                    ui.label("Bottom Text (optional):");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.thumb_params.bottom_text)
                                .desired_width(f32::INFINITY)
                                .hint_text("e.g. ZERO SURVIVORS"),
                        )
                        .changed()
                    {
                        self.thumb_dirty = true;
                    }

                    if ui
                        .checkbox(&mut self.thumb_params.all_caps, "ALL CAPS")
                        .changed()
                    {
                        self.thumb_dirty = true;
                    }

                    ui.add_space(4.0);
                    ui.label("Font:");
                    let cur_font_name = self
                        .fonts
                        .get(self.selected_font_idx)
                        .map(|f| f.name.as_str())
                        .unwrap_or("No fonts found");
                    egui::ComboBox::from_id_salt("font_combo")
                        .selected_text(cur_font_name)
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            for (i, f) in self.fonts.iter().enumerate() {
                                if ui
                                    .selectable_value(&mut self.selected_font_idx, i, &f.name)
                                    .changed()
                                {
                                    self.thumb_params.font_path = Some(f.path.clone());
                                    self.thumb_dirty = true;
                                }
                            }
                        });

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Top Size:");
                        if ui
                            .add(egui::Slider::new(&mut self.thumb_params.top_size, 40.0..=180.0))
                            .changed()
                        {
                            self.thumb_dirty = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Bottom Size:");
                        if ui
                            .add(egui::Slider::new(&mut self.thumb_params.bottom_size, 32.0..=150.0))
                            .changed()
                        {
                            self.thumb_dirty = true;
                        }
                    });

                    ui.add_space(4.0);
                    ui.label("Text Color:");
                    ui.horizontal_wrapped(|ui| {
                        for &(name, rgb) in &TEXT_COLORS {
                            let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                            let selected = self.thumb_params.color_rgb == rgb;
                            let btn = egui::Button::new(
                                RichText::new(name)
                                    .size(11.0)
                                    .color(if rgb[0] > 180 && rgb[1] > 180 {
                                        Color32::BLACK
                                    } else {
                                        Color32::WHITE
                                    }),
                            )
                            .fill(c)
                            .stroke(if selected {
                                egui::Stroke::new(2.5, Color32::WHITE)
                            } else {
                                egui::Stroke::NONE
                            });
                            if ui.add(btn).clicked() {
                                self.thumb_params.color_rgb = rgb;
                                self.thumb_dirty = true;
                            }
                        }
                    });

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Outline / Shadow:");
                        if ui
                            .add(egui::Slider::new(&mut self.thumb_params.outline_px, 0..=14))
                            .changed()
                        {
                            self.thumb_dirty = true;
                        }
                    });

                    if ui
                        .checkbox(
                            &mut self.thumb_params.auto_enhance,
                            "Auto-enhance (contrast, color & text fade)",
                        )
                        .changed()
                    {
                        self.thumb_dirty = true;
                    }

                    ui.add_space(6.0);
                    let src_is_uw = self
                        .thumb_src_frame
                        .as_ref()
                        .map(|f| is_ultrawide(f.width(), f.height()))
                        .unwrap_or(false);
                    let (pan_label, pan_enabled, pan_text) = {
                        let src = self.thumb_src_frame.as_ref().map(|f| (f.width(), f.height()));
                        let (cw, ch) = self.thumb_params.aspect.size();
                        let target = cw as f64 / ch as f64;
                        match src {
                            Some((w, h)) if h > 0 => {
                                let sa = w as f64 / h as f64;
                                if sa > target + 0.02 {
                                    ("Crop Pan (Left / Right):", true, "L <-> R")
                                } else if sa < target - 0.02 {
                                    ("Crop Pan (Up / Down):", true, "Up <-> Down")
                                } else {
                                    ("Crop Pan:", false, "L <-> R")
                                }
                            }
                            _ => ("Crop Pan:", src_is_uw, "L <-> R"),
                        }
                    };
                    ui.label(RichText::new(pan_label).strong());
                    ui.add_enabled_ui(pan_enabled, |ui| {
                        if ui
                            .add(
                                egui::Slider::new(&mut self.thumb_params.crop_pan, -1.0..=1.0)
                                    .text(pan_text),
                            )
                            .changed()
                        {
                            self.thumb_dirty = true;
                        }
                    });
                    if !pan_enabled && self.thumb_src_frame.is_some() {
                        ui.label(
                            RichText::new("Source already matches this canvas (pan not needed).")
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                    }

                    ui.add_space(12.0);
                    let save_btn = egui::Button::new(
                        RichText::new(match self.thumb_params.aspect {
                            ThumbAspect::Shorts9x16 => "SAVE THUMBNAIL (1080x1920 JPG)",
                            ThumbAspect::Landscape16x9 => "SAVE THUMBNAIL (1280x720 JPG)",
                        })
                            .size(14.0)
                            .strong()
                            .color(Color32::BLACK),
                    )
                    .fill(ACCENT)
                    .min_size(Vec2::new(ui.available_width(), 36.0));

                    if ui
                        .add_enabled(self.thumb_rendered.is_some(), save_btn)
                        .clicked()
                    {
                        if let Some(ref img) = self.thumb_rendered {
                            let stem = self
                                .thumb_video
                                .as_ref()
                                .and_then(|p| p.file_stem())
                                .and_then(|s| s.to_str())
                                .unwrap_or("thumbnail");
                            match save_thumbnail_jpg(img, &self.config.output_dir, stem) {
                                Ok((saved_path, bytes)) => {
                                    self.record_thumb_saved(saved_path, bytes)
                                }
                                Err(e) => self.record_thumb_save_failed(&e),
                            }
                        }
                    }

                    ui.label(
                        RichText::new(format!(
                            "Saves to: {}",
                            self.config.output_dir.display()
                        ))
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                    let save_as = egui::Button::new("Save As...")
                        .min_size(Vec2::new(ui.available_width(), 26.0));
                    if ui
                        .add_enabled(self.thumb_rendered.is_some(), save_as)
                        .on_hover_text("Choose exactly where to save this thumbnail")
                        .clicked()
                    {
                        self.save_thumbnail_as();
                    }
                    if self.thumb_rendered.is_none() {
                        ui.label(
                            RichText::new("Load a video and wait for a frame before saving.")
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                    }

                    if !self.thumb_status.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(&self.thumb_status).size(12.0).color(TEXT_MUTED));
                    }

                    if let Some((ok, msg)) = self.thumb_save_result.clone() {
                        ui.add_space(6.0);
                        let (fill, fg) = if ok {
                            (Color32::from_rgb(24, 64, 38), COLOR_OK)
                        } else {
                            (Color32::from_rgb(78, 28, 28), COLOR_ERR)
                        };
                        egui::Frame::new()
                            .fill(fill)
                            .inner_margin(8.0)
                            .corner_radius(4.0)
                            .show(ui, |ui| {
                                ui.label(RichText::new(if ok { "SAVED" } else { "SAVE FAILED" }).strong().color(fg));
                                ui.label(RichText::new(&msg).color(Color32::WHITE));
                            });
                    }
                    if let Some(ref saved) = self.thumb_last_saved.clone() {
                        ui.add_space(6.0);
                        let next_yt = primary_cta("Next: Upload to YouTube ->", ui.available_width());
                        if ui.add(next_yt).clicked() {
                            self.youtube.set_thumbnail(saved.clone());
                            if let Some(vp) = self.thumb_video.clone() {
                                let is_short = self.thumb_params.aspect == ThumbAspect::Shorts9x16;
                                let title = (!self.ai_title.trim().is_empty()).then(|| self.ai_title.clone());
                                let tags = (!self.ai_tags.trim().is_empty()).then(|| self.ai_tags.clone());
                                if let Some(sp) = self.thumb_paired_short.clone() {
                                    self.stop_all_previews();
                                    self.youtube.load_paired_videos(vp, sp, title, tags, None);
                                    self.youtube.set_thumbnail(saved.clone());
                                    if let Some(st) = self.thumb_last_saved_short.clone() {
                                        self.youtube.set_short_thumbnail(st);
                                    }
                                    self.tab = Tab::YouTube;
                                } else {
                                    self.open_in_youtube_upload(vp, is_short, title, tags, None);
                                    self.youtube.set_thumbnail(saved.clone());
                                }
                            } else {
                                self.stop_all_previews();
                                self.tab = Tab::YouTube;
                            }
                        }
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Show in Explorer").clicked() {
                                reveal_file_in_explorer(saved);
                            }
                            if ui.button("Open Image").clicked() {
                                open_with_default(saved);
                            }
                        });
                    }
                });
            });

        // Main left panel: Video selector, live preview, timeline & 6 sample frames
        egui::CentralPanel::default().show_inside(ui, |ui| {
            egui::ScrollArea::vertical()
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .id_salt("thumb_main_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Browse Video...").clicked() {
                    if let Some(p) = rfd::FileDialog::new()
                        .set_title("Choose video for thumbnail")
                        .set_directory(&self.config.output_dir)
                        .add_filter("Video files", &["mp4", "mkv", "mov"])
                        .pick_file()
                    {
                        self.load_thumbnail_video(p);
                    }
                }
                if let Some(ref vp) = self.thumb_video {
                    ui.label(
                        RichText::new(
                            vp.file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("video"),
                        )
                        .strong(),
                    );
                } else {
                    ui.label(
                        RichText::new("Pick any clip, compiled video, or click 'Browse Video...'")
                            .color(TEXT_MUTED),
                    );
                }
            });
            ui.separator();

            // Paired Main (16:9) + Companion Short (9:16) thumbnail mode
            if let Some(short_p) = self.thumb_paired_short.clone() {
                elevated_card_frame().show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        pill(ui, "PAIRED SHORT DETECTED", COLOR_AI);
                        ui.checkbox(
                            &mut self.thumb_create_both,
                            RichText::new("Create Both Thumbnails (16:9 + 9:16 Short)").strong(),
                        );
                        if self.thumb_create_both {
                            if ui
                                .selectable_label(!self.thumb_preview_short, "Preview Main (16:9)")
                                .clicked()
                            {
                                self.thumb_preview_short = false;
                                self.thumb_params.aspect = ThumbAspect::Landscape16x9;
                                self.thumb_dirty = true;
                            }
                            if ui
                                .selectable_label(self.thumb_preview_short, "Preview Short (9:16)")
                                .clicked()
                            {
                                self.thumb_preview_short = true;
                                self.thumb_params.aspect = ThumbAspect::Shorts9x16;
                                self.thumb_dirty = true;
                            }
                            if ui
                                .add_enabled(
                                    self.thumb_src_frame.is_some(),
                                    primary_cta("Save Both Thumbnails", 180.0),
                                )
                                .on_hover_text("Saves both 16:9 Main and 9:16 Short thumbnails in one click and attaches them to YouTube Upload")
                                .clicked()
                            {
                                self.save_paired_thumbnails();
                            }
                        }
                        let sname = short_p.file_name().and_then(|s| s.to_str()).unwrap_or("short.mp4");
                        ui.label(RichText::new(format!("Short: {sname}")).size(11.0).color(TEXT_MUTED));
                    });
                });
                ui.add_space(6.0);
            }

            // Mode toggle: Thumbnail Overlay vs Live Playable Video Scrubber
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(!self.thumb_live_mode, "Thumbnail Preview (with Text)")
                    .clicked()
                {
                    self.thumb_player.stop();
                    self.thumb_live_mode = false;
                }
                if ui
                    .selectable_label(self.thumb_live_mode, "Live Video Player (Play & Pick Frame)")
                    .on_hover_text("Play and scrub smoothly to find the exact kill/explosion frame, then click Use Frame")
                    .clicked()
                {
                    self.thumb_live_mode = true;
                }
            });
            ui.add_space(4.0);

            // Preview area keeps the selected thumbnail aspect (16:9 or 9:16).
            let avail_w = ui.available_width().max(320.0);
            let max_h = (ui.available_height() - 210.0).max(200.0);
            let (canvas_w, canvas_h) = self.thumb_params.aspect.size();
            let aspect = canvas_w as f32 / canvas_h as f32;
            let mut preview_w = avail_w;
            let mut preview_h = preview_w / aspect;
            if preview_h > max_h {
                preview_h = max_h;
                preview_w = preview_h * aspect;
            }

            if self.thumb_live_mode {
                let pctx = ui.ctx().clone();
                let resp = self.thumb_player.ui(
                    ui,
                    &pctx,
                    &self.tools,
                    self.config.music_preview_volume,
                    self.config.music_preview_muted,
                    Vec2::new(preview_w, preview_h),
                    true,
                );
                if resp.use_frame_clicked {
                    self.thumb_live_mode = false;
                    self.request_thumb_frame(resp.position);
                }
            } else if let Some(ref tex) = self.thumb_preview_tex {
                ui.image((tex.id(), Vec2::new(preview_w, preview_h)));
            } else {
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(preview_w, preview_h), egui::Sense::hover());
                ui.painter().rect_filled(rect, 8.0, PANEL_DARK);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    if self.thumb_loading_frame {
                        "Extracting frame..."
                    } else {
                        "No video loaded"
                    },
                    egui::FontId::proportional(16.0),
                    TEXT_MUTED,
                );
            }

            ui.add_space(6.0);

            // Timeline scrubber + fine-step buttons
            if let Some(ref info) = self.thumb_info.clone() {
                let max_t = (info.duration - 0.05).max(0.1);
                let mut t = self.thumb_time;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(fmt_ts(t)).monospace());
                    let slider = ui.add(
                        egui::Slider::new(&mut t, 0.0..=max_t)
                            .show_value(false)
                            .trailing_fill(true),
                    );
                    if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                        self.request_thumb_frame(t);
                    } else if slider.changed() {
                        self.thumb_time = t;
                    }
                    ui.label(RichText::new(fmt_ts(info.duration)).monospace().color(TEXT_MUTED));
                });

                ui.horizontal(|ui| {
                    for delta in [-5.0, -1.0, -0.2, 0.2, 1.0, 5.0] {
                        let lbl = if delta > 0.0 {
                            format!("+{delta}s")
                        } else {
                            format!("{delta}s")
                        };
                        if ui.button(lbl).clicked() {
                            self.request_thumb_frame(self.thumb_time + delta);
                        }
                    }
                });

                ui.add_space(6.0);
                ui.label(RichText::new("Sample Frames (click to jump):").size(12.0).color(TEXT_MUTED));
                let mut jump_to: Option<f64> = None;
                ui.horizontal(|ui| {
                    let sw = ((ui.available_width() - 40.0) / 6.0).clamp(70.0, 140.0);
                    let sh = sw * 9.0 / 16.0;
                    for slot in &self.thumb_samples {
                        if let Some((ts, tex)) = slot {
                            let img_btn = egui::ImageButton::new((tex.id(), Vec2::new(sw, sh)));
                            if ui
                                .add(img_btn)
                                .on_hover_text(format!("Jump to {}", fmt_ts(*ts)))
                                .clicked()
                            {
                                jump_to = Some(*ts);
                            }
                        } else {
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(sw, sh), egui::Sense::hover());
                            ui.painter().rect_filled(rect, 2.0, PANEL_DARK);
                        }
                    }
                });
                if let Some(ts) = jump_to {
                    self.request_thumb_frame(ts);
                }
            }
            });
        });
    }
}

impl eframe::App for ClipFarmApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);

        // Periodic background Ollama health refresh (every 15s while Local AI is enabled)
        if self.config.ai_enabled
            && !self.ollama_probing
            && self.ollama_last_probe.elapsed() >= std::time::Duration::from_secs(15)
        {
            self.probe_ollama(false);
        }

        // Ctrl+Z Undo Sort on Clip Stitcher when no text field is focused
        if self.tab == Tab::Stitcher && !ctx.wants_keyboard_input() {
            let undo_pressed = ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z));
            if undo_pressed {
                self.undo_clip_order();
            }
        }

        // OS file drag-and-drop onto window adds video files to Clip Stitcher
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.tab = Tab::Stitcher;
            self.add_dropped_video_files(dropped);
        }

        // Keep repainting smoothly while background jobs are running
        if self.stitching
            || self.trim_scanning
            || self.music_analyzing
            || !self.probing_paths.is_empty()
            || !self.compiled_probing.is_empty()
            || self.thumb_loading_frame
            || self.music.busy()
            || self.ollama_probing
            || self.ai_thumb_busy
            || self.ai_opener_busy
            || self.shorts.busy()
            || self.youtube.busy()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }

        self.render_top_bar(ctx);

        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(&self.status_msg)
                        .size(12.0)
                        .color(if self.status_is_err { COLOR_ERR } else { TEXT_MUTED }),
                );
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Stitcher => self.render_stitcher_tab(ui),
            Tab::MyVideos => self.render_my_videos_tab(ui),
            Tab::Thumbnail => self.render_thumbnail_tab(ui),
            Tab::Music => self.render_music_tab(ui),
            Tab::Shorts => self.render_shorts_tab(ui, ctx),
            Tab::YouTube => self.render_youtube_tab(ui, ctx),
        });
    }
}

fn rgba_to_tex(ctx: &egui::Context, name: &str, img: &RgbaImage) -> TextureHandle {
    let size = [img.width() as usize, img.height() as usize];
    let color_img = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    ctx.load_texture(name, color_img, TextureOptions::LINEAR)
}

fn apply_theme(ctx: &egui::Context) {
    crate::theme::apply_theme(ctx);
}

#[allow(dead_code)]
fn _keep_placeholder(_: &Path) -> RgbaImage {
    solid_placeholder(16, 9, [24, 24, 29])
}
