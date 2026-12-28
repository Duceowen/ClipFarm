//! Shorts Remix tab UI — step-by-step workflow with live playable 9:16 preview and AI badges.

use crate::config::{AppConfig, TransitionPreset};
use crate::ffmpeg::{
    probe_video, reveal_file_in_explorer, EncoderKind, Tools, VideoInfo,
};
use crate::library::{fmt_dur, fmt_ts};
use crate::music::{scan_library, PreviewPlayer};
use crate::preview_player::{PreviewFraming, VideoPreviewPlayer};
use crate::shorts::{
    ai_pick_moments, apply_ai_picks, apply_order, export_short, fit_to_budget, included_total,
    nudge, scan_video, FramingMode, Highlight, JobControl, OrderMode, PeakKind, ShortJob,
    ShortSegment, ShortsAiOutcome, DEFAULT_MAX_SECS,
};
use crate::theme::{
    banner_frame, card_frame, pill, primary_cta, row_frame, step_header, studio_progress_bar,
    ACCENT, COLOR_AI, COLOR_ERR, COLOR_INFO, COLOR_OK, COLOR_WARN, TEXT_MAIN, TEXT_MUTED,
};
use eframe::egui::{self, Color32, RichText, Vec2};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

enum ShortsEvent {
    ScanProgress(String),
    ScanDone(Result<crate::shorts::ScanResult, String>),
    ExportProgress(f32, String),
    ExportDone(Result<(PathBuf, f64), String>),
    AiDone(Result<ShortsAiOutcome, String>),
}

pub enum ShortsAction {
    Status(String, bool),
    MakeThumbnail(PathBuf),
    UploadToYouTube {
        path: PathBuf,
        music_credit: Option<String>,
    },
    Saved {
        path: PathBuf,
        music_credit: Option<String>,
    },
    FindMusic,
}

pub struct ShortsUi {
    tx: Sender<ShortsEvent>,
    rx: Receiver<ShortsEvent>,
    pub source: Option<PathBuf>,
    source_info: Option<VideoInfo>,
    highlights: Vec<Highlight>,
    detected_count: usize,
    scan_note: String,
    scanning: bool,
    scan_cancel: Arc<AtomicBool>,
    max_secs: f64,
    max_text: String,
    order_mode: OrderMode,
    framing: FramingMode,
    pan: f32,
    transition: TransitionPreset,
    keep_game_audio: bool,
    auto_muted_compiled_hint: bool,
    music_path: Option<PathBuf>,
    music_preview: PreviewPlayer,
    music_tracks: Vec<(PathBuf, String)>,
    music_dir_loaded: Option<PathBuf>,
    music_dir_mtime: Option<std::time::SystemTime>,
    music_scanned_at: Option<std::time::Instant>,
    player: VideoPreviewPlayer,
    exporting: bool,
    export_ctl: JobControl,
    export_progress: f32,
    export_status: String,
    last_saved: Option<PathBuf>,
    export_error: Option<String>,
    ai_busy: bool,
    ai_cancel: Arc<AtomicBool>,
    ai_status: String,
    ai_err: bool,
    ai_started: Option<std::time::Instant>,
    pending_load: Option<PathBuf>,
}

impl ShortsUi {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            source: None,
            source_info: None,
            highlights: Vec::new(),
            detected_count: 0,
            scan_note: String::new(),
            scanning: false,
            scan_cancel: Arc::new(AtomicBool::new(false)),
            max_secs: DEFAULT_MAX_SECS,
            max_text: "120".to_string(),
            order_mode: OrderMode::HookFirst,
            framing: FramingMode::CenterCrop,
            pan: 0.0,
            transition: TransitionPreset::InstantCut,
            keep_game_audio: true,
            auto_muted_compiled_hint: false,
            music_path: None,
            music_preview: PreviewPlayer::new(),
            music_tracks: Vec::new(),
            music_dir_loaded: None,
            music_dir_mtime: None,
            music_scanned_at: None,
            player: VideoPreviewPlayer::new("shorts_live_preview"),
            exporting: false,
            export_ctl: JobControl::new(),
            export_progress: 0.0,
            export_status: String::new(),
            last_saved: None,
            export_error: None,
            ai_busy: false,
            ai_cancel: Arc::new(AtomicBool::new(false)),
            ai_status: String::new(),
            ai_err: false,
            ai_started: None,
            pending_load: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.scanning || self.exporting || self.ai_busy || self.player.is_playing()
    }

    pub fn stop_preview(&mut self) {
        self.player.stop();
        self.music_preview.stop();
    }

    pub fn load_and_scan(&mut self, path: PathBuf) {
        self.pending_load = Some(path);
    }

    /// Select a music track from Music Library (or Stitcher) and refresh the Shorts dropdown.
    pub fn set_music(&mut self, path: PathBuf, music_dir: &std::path::Path) {
        self.music_preview.stop();
        self.music_path = Some(path);
        self.refresh_music_tracks(music_dir, true);
    }

    /// True if `path` lives inside the compiled videos folder (`_compiled` or `output_dir`).
    pub fn is_compiled_video_path(path: &std::path::Path, output_dir: &std::path::Path) -> bool {
        if path.starts_with(output_dir) {
            return true;
        }
        path.components().any(|c| {
            c.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case("_compiled")
        })
    }

    fn current_preview_framing(&self) -> PreviewFraming {
        match self.framing {
            FramingMode::CenterCrop => PreviewFraming::ShortsCenterCrop { pan: self.pan },
            FramingMode::BlurredBackground => PreviewFraming::ShortsBlurredBg,
        }
    }

    fn set_source(
        &mut self,
        path: PathBuf,
        output_dir: &std::path::Path,
        tools: &Tools,
        volume: u8,
        muted: bool,
    ) {
        let compiled = Self::is_compiled_video_path(&path, output_dir);
        self.keep_game_audio = !compiled;
        self.auto_muted_compiled_hint = compiled;
        self.scan_cancel.store(true, Ordering::Relaxed);
        self.ai_cancel.store(true, Ordering::Relaxed);
        self.player.stop();
        self.source = Some(path.clone());
        self.source_info = None;
        self.highlights.clear();
        self.detected_count = 0;
        self.scan_note.clear();
        self.last_saved = None;
        self.export_error = None;
        self.ai_status.clear();
        self.ai_err = false;
        self.player
            .load(path, None, self.current_preview_framing(), tools, volume, muted, false);
    }

    fn start_scan(&mut self, tools: &Tools) {
        let Some(src) = self.source.clone() else { return };
        let (Some(ffmpeg), Some(ffprobe)) = (tools.ffmpeg.clone(), tools.ffprobe.clone()) else {
            self.scan_note = "FFmpeg / ffprobe not found.".to_string();
            return;
        };
        self.scan_cancel = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&self.scan_cancel);
        let tx = self.tx.clone();
        self.scanning = true;
        self.scan_note = "Scanning audio peaks & visual action...".to_string();
        std::thread::spawn(move || {
            let res = scan_video(&ffmpeg, &ffprobe, &src, Some(&cancel));
            let _ = tx.send(ShortsEvent::ScanDone(res));
        });
    }

    fn poll(&mut self, tools: &Tools, volume: u8, muted: bool) -> Vec<ShortsAction> {
        let mut actions = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                ShortsEvent::ScanProgress(m) => self.scan_note = m,
                ShortsEvent::ScanDone(res) => {
                    self.scanning = false;
                    match res {
                        Ok(r) => {
                            let vi = VideoInfo {
                                duration: r.duration,
                                width: r.width,
                                height: r.height,
                                fps: 30.0,
                                has_audio: r.has_audio,
                            };
                            self.source_info = Some(vi.clone());
                            self.player.update_info(&vi);
                            self.detected_count = r.highlights.len();
                            self.highlights = r.highlights;
                            fit_to_budget(&mut self.highlights, self.max_secs, self.transition);
                            apply_order(&mut self.highlights, self.order_mode);
                            let inc = self.highlights.iter().filter(|h| h.included).count();
                            self.scan_note = format!(
                                "Found {} highlight(s) in {:.1}s ({} audio bins, {} visual samples) — {} fit in {}.",
                                self.detected_count,
                                r.scan_secs,
                                r.audio_bins,
                                r.visual_samples,
                                inc,
                                fmt_dur(self.max_secs)
                            );
                            if !r.has_audio {
                                self.scan_note.push_str(" (No audio track: visual action only.)");
                            }
                            actions.push(ShortsAction::Status(self.scan_note.clone(), false));
                            if let Some(first) = self.highlights.iter().find(|h| h.included).or(self.highlights.first()) {
                                self.player.seek_to(first.peak, tools, volume, muted, false);
                            }
                        }
                        Err(e) => {
                            self.scan_note = if e == "Cancelled." {
                                "Scan cancelled.".to_string()
                            } else {
                                format!("Scan failed: {e}")
                            };
                            actions.push(ShortsAction::Status(self.scan_note.clone(), e != "Cancelled."));
                        }
                    }
                }
                ShortsEvent::ExportProgress(p, m) => {
                    self.export_progress = p;
                    self.export_status = m;
                }
                ShortsEvent::ExportDone(res) => {
                    self.exporting = false;
                    match res {
                        Ok((p, secs)) => {
                            self.export_progress = 1.0;
                            self.export_status = format!("Saved in {secs:.1}s");
                            self.last_saved = Some(p.clone());
                            self.export_error = None;
                            let credit = self
                                .music_path
                                .as_ref()
                                .and_then(|mp| crate::music::read_sidecar(mp))
                                .map(|m| m.attribution)
                                .filter(|s| !s.trim().is_empty());
                            actions.push(ShortsAction::Saved {
                                path: p,
                                music_credit: credit,
                            });
                        }
                        Err(e) => {
                            if e == "Cancelled." {
                                self.export_status = "Export cancelled.".to_string();
                            } else {
                                self.export_error = Some(e.clone());
                                self.export_status = "Export failed.".to_string();
                            }
                            actions.push(ShortsAction::Status(self.export_status.clone(), e != "Cancelled."));
                        }
                    }
                }
                ShortsEvent::AiDone(res) => {
                    self.ai_busy = false;
                    match res {
                        Ok(o) => {
                            apply_ai_picks(&mut self.highlights, &o, self.max_secs, self.transition);
                            let inc = self.highlights.iter().filter(|h| h.included).count();
                            let tot = included_total(&self.highlights, self.transition);
                            self.ai_err = false;
                            let elapsed = self.ai_started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
                            self.ai_status = if o.summary.is_empty() {
                                format!("AI picked {inc} highlight(s) ({}) in {elapsed:.1}s — hook first -> finale.", fmt_dur(tot))
                            } else {
                                format!("AI picked {inc} highlight(s) ({}) in {elapsed:.1}s — {}", fmt_dur(tot), o.summary)
                            };
                            actions.push(ShortsAction::Status(self.ai_status.clone(), false));
                            if let Some(first) = self.highlights.iter().find(|h| h.included) {
                                self.player.seek_to(first.start, tools, volume, muted, false);
                            }
                        }
                        Err(e) => {
                            self.ai_err = e != "Cancelled.";
                            self.ai_status = if e == "Cancelled." {
                                "AI pick cancelled.".to_string()
                            } else {
                                format!("AI pick failed: {e}")
                            };
                            actions.push(ShortsAction::Status(self.ai_status.clone(), self.ai_err));
                        }
                    }
                }
            }
        }
        actions
    }

    fn start_export(&mut self, tools: &Tools, config: &AppConfig, detected: EncoderKind) {
        let Some(src) = self.source.clone() else { return };
        let (Some(ffmpeg), Some(ffprobe)) = (tools.ffmpeg.clone(), tools.ffprobe.clone()) else {
            self.export_error = Some("FFmpeg / ffprobe not found.".into());
            return;
        };
        let segs: Vec<ShortSegment> = self
            .highlights
            .iter()
            .filter(|h| h.included && h.len() >= 0.4)
            .map(|h| ShortSegment { start: h.start, end: h.end })
            .collect();
        if segs.is_empty() {
            self.export_error = Some("Check at least one highlight to export.".into());
            return;
        }
        let output_dir = config.output_dir.clone();
        let encoder = EncoderKind::from_choice(config.encoder_choice, detected);
        let framing = self.framing;
        let pan = self.pan;
        let transition = self.transition;
        let keep_game_audio = self.keep_game_audio;
        let game_audio_volume = config.game_audio_volume;
        let music_volume = config.music_volume;
        let audio_normalize_enabled = config.audio_normalize_enabled;
        let music_path = self.music_path.clone();

        self.player.stop();
        self.export_ctl = JobControl::new();
        let ctl = self.export_ctl.clone();
        let tx = self.tx.clone();
        self.exporting = true;
        self.export_progress = 0.0;
        self.export_status = "Starting 9:16 export...".to_string();
        self.export_error = None;

        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let info = match probe_video(&ffprobe, &src) {
                Ok(i) => i,
                Err(e) => {
                    let _ = tx.send(ShortsEvent::ExportDone(Err(e)));
                    return;
                }
            };
            let job = ShortJob {
                ffmpeg,
                source: src,
                info,
                segments: segs,
                output_dir,
                framing,
                pan,
                transition,
                keep_game_audio,
                game_audio_volume,
                music_path,
                music_volume,
                audio_normalize_enabled,
                encoder,
            };
            let txp = tx.clone();
            let res = export_short(&job, &ctl, |pct, msg| {
                let _ = txp.send(ShortsEvent::ExportProgress(pct, msg.to_string()));
            })
            .map(|p| (p, t0.elapsed().as_secs_f64()));
            let _ = tx.send(ShortsEvent::ExportDone(res));
        });
    }

    fn start_ai(&mut self, tools: &Tools, config: &AppConfig, model: String) {
        let Some(src) = self.source.clone() else { return };
        let Some(ffmpeg) = tools.ffmpeg.clone() else { return };
        let url = config.ollama_url.clone();
        let vibe = config.ai_vibe_hint.clone();
        let highlights = self.highlights.clone();
        let max_secs = self.max_secs;
        self.ai_cancel = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&self.ai_cancel);
        let tx = self.tx.clone();
        self.ai_busy = true;
        self.ai_err = false;
        self.ai_started = Some(std::time::Instant::now());
        self.ai_status = format!("AI ({model}) inspecting top highlight frames...");
        std::thread::spawn(move || {
            let res = ai_pick_moments(&ffmpeg, &src, &highlights, max_secs, &url, &model, Some(&cancel), &vibe);
            let _ = tx.send(ShortsEvent::AiDone(res));
        });
    }

    /// Rescan the local music library when the folder changed, a track was added
    /// (folder mtime), the user clicked Refresh, or the Shorts tab was opened.
    pub fn refresh_music_tracks(&mut self, music_dir: &std::path::Path, force: bool) {
        let mtime = std::fs::metadata(music_dir).and_then(|m| m.modified()).ok();
        let dir_changed = self.music_dir_loaded.as_deref() != Some(music_dir);
        let content_changed = mtime != self.music_dir_mtime;
        // Directory timestamps can be coarse, so also rescan every couple of seconds
        // while Shorts Remix is open (a download finishing in the background still shows up).
        let stale = self
            .music_scanned_at
            .map(|t| t.elapsed() >= std::time::Duration::from_secs(2))
            .unwrap_or(true);
        if force || dir_changed || content_changed || stale {
            self.music_tracks = scan_library(music_dir)
                .into_iter()
                .map(|t| (t.path, t.file_name))
                .collect();
            self.music_dir_loaded = Some(music_dir.to_path_buf());
            self.music_dir_mtime = mtime;
            self.music_scanned_at = Some(std::time::Instant::now());
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        tools: &Tools,
        config: &AppConfig,
        detected_encoder: EncoderKind,
        ai_on: bool,
        ai_model: String,
        volume: u8,
        muted: bool,
    ) -> Vec<ShortsAction> {
        let mut actions = self.poll(tools, volume, muted);

        if let Some(p) = self.pending_load.take() {
            self.set_source(p, &config.output_dir, tools, volume, muted);
            self.start_scan(tools);
        }

        self.refresh_music_tracks(&config.music_dir, false);

        // Keep live 9:16 preview framing synced with user controls
        self.player.set_framing(self.current_preview_framing(), tools, volume, muted);

        // Right SidePanel: Live Playable 9:16 Preview
        egui::SidePanel::right("shorts_live_preview_panel")
            .resizable(false)
            .exact_width(316.0)
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .id_salt("shorts_preview_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Live 9:16 Preview").size(14.0).strong().color(TEXT_MAIN));
                        pill(ui, "1080x1920", COLOR_INFO);
                    });
                    ui.add_space(4.0);
                    self.player.ui(
                        ui,
                        ctx,
                        tools,
                        volume,
                        muted,
                        Vec2::new(270.0, 480.0),
                        false,
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Tip: click Play on any highlight to jump straight to it.")
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                });
                });
            });

        // Main central workflow with clear numbered step cards
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .id_salt("shorts_main_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
            // STEP 1: Source Video
            card_frame().show(ui, |ui| {
                step_header(
                    ui,
                    1,
                    "Pick Source Video",
                    "Auto-scans for kills, explosions, and action peaks",
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!self.busy(), egui::Button::new("Browse Any Video..."))
                        .clicked()
                    {
                        if let Some(p) = rfd::FileDialog::new()
                            .set_title("Choose a video to remix into a Short")
                            .set_directory(&config.output_dir)
                            .add_filter("Video", &["mp4", "mkv", "mov", "webm"])
                            .pick_file()
                        {
                            self.set_source(p, &config.output_dir, tools, volume, muted);
                            self.start_scan(tools);
                        }
                    }
                    if self.source.is_some() {
                        if self.scanning {
                            if ui.button("Cancel Scan").clicked() {
                                self.scan_cancel.store(true, Ordering::Relaxed);
                            }
                        } else if ui
                            .add_enabled(!self.exporting && !self.ai_busy, egui::Button::new("Rescan Action"))
                            .clicked()
                        {
                            self.start_scan(tools);
                        }
                    }
                    if let Some(src) = &self.source {
                        let name = src.file_name().and_then(|s| s.to_str()).unwrap_or("video");
                        pill(ui, name, COLOR_INFO);
                        if let Some(vi) = &self.source_info {
                            pill(ui, &format!("{} · {}x{}", fmt_dur(vi.duration), vi.width, vi.height), TEXT_MUTED);
                        }
                    }
                });
                if self.scanning {
                    ui.add_space(6.0);
                    studio_progress_bar(
                        ui,
                        "shorts_scan_progress",
                        None,
                        if self.scan_note.is_empty() {
                            "Scanning audio peaks & visual action..."
                        } else {
                            &self.scan_note
                        },
                        "Scanning",
                    );
                } else if !self.scan_note.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(&self.scan_note).size(11.5).color(TEXT_MUTED));
                }
            });

            ui.add_space(8.0);

            // STEP 2: Target Length, Ordering & AI Picker
            let mut refit = false;
            let mut reorder = false;
            card_frame().show(ui, |ui| {
                step_header(
                    ui,
                    2,
                    "Length, Ordering & AI",
                    "Cap under 2:00 and choose how highlights are sequenced",
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Max Length:").strong());
                    for (lbl, secs) in [("30s", 30.0), ("60s", 60.0), ("90s", 90.0), ("2:00", 120.0)] {
                        if ui
                            .selectable_label((self.max_secs - secs).abs() < 0.5, lbl)
                            .clicked()
                        {
                            self.max_secs = secs;
                            self.max_text = format!("{}", secs as u32);
                            refit = true;
                        }
                    }
                    ui.label("Custom (s):");
                    let r = ui.add(egui::TextEdit::singleline(&mut self.max_text).desired_width(48.0));
                    if r.changed() {
                        if let Ok(v) = self.max_text.trim().parse::<f64>() {
                            let c = v.clamp(10.0, 120.0);
                            if (c - self.max_secs).abs() > 0.1 {
                                self.max_secs = c;
                                refit = true;
                            }
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Order:").strong());
                    if ui
                        .selectable_value(&mut self.order_mode, OrderMode::HookFirst, "Hook First (Best Action #1)")
                        .on_hover_text("Puts the highest-impact explosion/kill first to hook Shorts viewers immediately")
                        .changed()
                    {
                        reorder = true;
                    }
                    if ui
                        .selectable_value(&mut self.order_mode, OrderMode::Chronological, "Chronological")
                        .on_hover_text("Keeps highlights in the order they occurred in the video")
                        .changed()
                    {
                        reorder = true;
                    }
                    if ui
                        .add_enabled(!self.highlights.is_empty() && !self.scanning, egui::Button::new("Auto-Fit to Cap"))
                        .on_hover_text("Automatically selects the top-scoring highlights that fit under your max length")
                        .clicked()
                    {
                        refit = true;
                    }
                });

                if ai_on {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        pill(ui, "LOCAL AI", COLOR_AI);
                        if self.ai_busy {
                            if ui.button("Cancel AI").clicked() {
                                self.ai_cancel.store(true, Ordering::Relaxed);
                            }
                        } else if ui
                            .add_enabled(
                                !self.highlights.is_empty() && !self.scanning && !self.exporting,
                                egui::Button::new(RichText::new("AI Pick Kills & Explosions").strong()),
                            )
                            .on_hover_text("Sends top candidate frames to your local Ollama model to pick and order the best hook and finale")
                            .clicked()
                        {
                            self.start_ai(tools, config, ai_model);
                        }
                    });
                    if self.ai_busy {
                        ui.add_space(4.0);
                        let secs = self.ai_started.map(|t| t.elapsed().as_secs()).unwrap_or(0);
                        studio_progress_bar(
                            ui,
                            "shorts_ai_progress",
                            None,
                            "AI analyzing highlight frames for best hook & finale...",
                            &format!("{secs}s"),
                        );
                    }
                    if !self.ai_status.is_empty() {
                        ui.add_space(4.0);
                        banner_frame(if self.ai_err { COLOR_ERR } else { COLOR_OK }).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&self.ai_status)
                                        .size(12.0)
                                        .color(if self.ai_err { COLOR_ERR } else { COLOR_OK }),
                                );
                                if ui.small_button("Dismiss").clicked() {
                                    self.ai_status.clear();
                                }
                            });
                        });
                    }
                }
            });

            if refit {
                fit_to_budget(&mut self.highlights, self.max_secs, self.transition);
                apply_order(&mut self.highlights, self.order_mode);
            } else if reorder {
                apply_order(&mut self.highlights, self.order_mode);
            }

            ui.add_space(8.0);

            // STEP 3: Highlights List
            let total = included_total(&self.highlights, self.transition);
            let over = total > self.max_secs + 0.05;
            let budget_col = if over {
                COLOR_ERR
            } else if total > self.max_secs * 0.9 {
                COLOR_WARN
            } else {
                COLOR_OK
            };

            card_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    step_header(ui, 3, &format!("Highlights ({})", self.highlights.len()), "");
                    pill(
                        ui,
                        &format!("{} / {} max", fmt_dur(total), fmt_dur(self.max_secs)),
                        budget_col,
                    );
                    if ui
                        .add_enabled(!self.highlights.is_empty(), egui::Button::new("Include All"))
                        .clicked()
                    {
                        for h in &mut self.highlights {
                            h.included = true;
                        }
                    }
                    if ui
                        .add_enabled(!self.highlights.is_empty(), egui::Button::new("Clear All"))
                        .clicked()
                    {
                        for h in &mut self.highlights {
                            h.included = false;
                        }
                    }
                });
                if over {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Over max length — uncheck highlights or click Auto-Fit to Cap.")
                            .size(11.5)
                            .color(COLOR_ERR),
                    );
                }

                ui.add_space(6.0);
                let src_dur = self.source_info.as_ref().map(|v| v.duration).unwrap_or(3600.0);
                let mut move_up: Option<usize> = None;
                let mut move_down: Option<usize> = None;
                let mut jump_to: Option<f64> = None;
                let total_len = self.highlights.len();
                let included_indices: Vec<usize> = self
                    .highlights
                    .iter()
                    .enumerate()
                    .filter(|(_, h)| h.included)
                    .map(|(i, _)| i)
                    .collect();
                let first_inc = included_indices.first().copied();
                let last_inc = if included_indices.len() >= 2 {
                    included_indices.last().copied()
                } else {
                    None
                };

                egui::ScrollArea::vertical().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .id_salt("shorts_hl_list")
                    .max_height(260.0)
                    .show(ui, |ui| {
                        if self.highlights.is_empty() {
                            ui.label(
                                RichText::new("Pick a video above (or click Make Short in My Videos) to auto-detect action highlights.")
                                    .color(TEXT_MUTED),
                            );
                        }
                        for (i, h) in self.highlights.iter_mut().enumerate() {
                            row_frame(i % 2 == 1).show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.checkbox(&mut h.included, "");
                                    if ui
                                        .small_button("Play")
                                        .on_hover_text("Play this highlight in the live 9:16 preview")
                                        .clicked()
                                    {
                                        jump_to = Some(h.start);
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "{} -> {} ({})",
                                            fmt_ts(h.start),
                                            fmt_ts(h.end),
                                            fmt_dur(h.len())
                                        ))
                                        .monospace()
                                        .strong()
                                        .color(if h.included { TEXT_MAIN } else { TEXT_MUTED }),
                                    );

                                    // Role / AI / Kind badges
                                    if first_inc == Some(i) {
                                        pill(ui, "#1 Hook", COLOR_WARN)
                                            .on_hover_text("Opening clip of your Short");
                                    } else if last_inc == Some(i) {
                                        pill(ui, "Finale", COLOR_AI)
                                            .on_hover_text("Closing clip of your Short");
                                    }
                                    if !h.ai_reason.is_empty() {
                                        let reason = h.ai_reason.clone();
                                        pill(ui, "AI Pick", COLOR_OK).on_hover_text(reason);
                                    }
                                    let (kind_lbl, kind_col) = match h.kind {
                                        PeakKind::Explosion => ("Explosion", ACCENT),
                                        PeakKind::Impact => ("Impact", COLOR_WARN),
                                        PeakKind::Action => ("Action", COLOR_INFO),
                                    };
                                    pill(ui, kind_lbl, kind_col)
                                        .on_hover_text(format!("Action score: {:.0}%", h.score * 100.0));

                                    // Start/end ±1s nudges
                                    if ui.small_button("-1s").on_hover_text("Start 1s earlier").clicked() {
                                        nudge(h, -1.0, 0.0, src_dur);
                                    }
                                    if ui.small_button("+1s").on_hover_text("Start 1s later").clicked() {
                                        nudge(h, 1.0, 0.0, src_dur);
                                    }
                                    if ui.small_button("e-1s").on_hover_text("End 1s earlier").clicked() {
                                        nudge(h, 0.0, -1.0, src_dur);
                                    }
                                    if ui.small_button("e+1s").on_hover_text("End 1s later").clicked() {
                                        nudge(h, 0.0, 1.0, src_dur);
                                    }
                                    if i > 0 && ui.small_button("Up").clicked() {
                                        move_up = Some(i);
                                    }
                                    if i + 1 < total_len && ui.small_button("Dn").clicked() {
                                        move_down = Some(i);
                                    }
                                });
                            });
                        }
                    });
                if let Some(i) = move_up {
                    self.highlights.swap(i, i - 1);
                }
                if let Some(i) = move_down {
                    self.highlights.swap(i, i + 1);
                }
                if let Some(ts) = jump_to {
                    self.player.seek_to(ts, tools, volume, muted, true);
                }
            });

            ui.add_space(8.0);

            // STEP 4: Framing, Audio & Export
            card_frame().show(ui, |ui| {
                step_header(ui, 4, "9:16 Framing, Audio & Export", "Exports crisp 1080x1920 H.264 MP4");
                ui.add_space(6.0);

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Framing:").strong());
                    for m in [FramingMode::CenterCrop, FramingMode::BlurredBackground] {
                        ui.selectable_value(&mut self.framing, m, m.label());
                    }
                    if self.framing == FramingMode::CenterCrop {
                        ui.label("Pan:");
                        ui.add(
                            egui::Slider::new(&mut self.pan, -1.0..=1.0)
                                .custom_formatter(|v, _| format!("{:+.0}%", v * 100.0)),
                        );
                        if ui.small_button("Center").clicked() {
                            self.pan = 0.0;
                        }
                    }
                });

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Transition:");
                    egui::ComboBox::from_id_salt("shorts_trans")
                        .selected_text(self.transition.label())
                        .show_ui(ui, |ui| {
                            for p in [
                                TransitionPreset::InstantCut,
                                TransitionPreset::QuickFade,
                                TransitionPreset::FlashWhite,
                                TransitionPreset::Dissolve,
                            ] {
                                ui.selectable_value(&mut self.transition, p, p.label());
                            }
                        });
                    if ui.checkbox(&mut self.keep_game_audio, "Keep game audio").changed() {
                        if self.keep_game_audio {
                            self.auto_muted_compiled_hint = false;
                        }
                    }
                    if !self.keep_game_audio && self.auto_muted_compiled_hint {
                        ui.label(
                            RichText::new("Off by default for compiled videos so baked-in music doesn't get chopped up — pick a clean track below.")
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                    }
                });

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Music:").strong());
                    let cur = self
                        .music_path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .and_then(|s| s.to_str())
                        .unwrap_or("None");
                    egui::ComboBox::from_id_salt("shorts_music")
                        .selected_text(cur)
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.music_path, None, "None");
                            for (p, name) in &self.music_tracks {
                                ui.selectable_value(&mut self.music_path, Some(p.clone()), name);
                            }
                        });
                    if let Some(ref mp) = self.music_path.clone() {
                        let key = mp.to_string_lossy().to_string();
                        let playing = self.music_preview.playing().as_deref() == Some(key.as_str());
                        if let Some(err) = self.music_preview.take_error() {
                            actions.push(ShortsAction::Status(err, true));
                        }
                        if self.music_preview.is_active() {
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(250));
                        }
                        if ui.button(if playing { "Stop Preview" } else { "Preview" }).clicked() {
                            if playing {
                                self.music_preview.stop();
                            } else if let Some(fp) = tools.ffplay.as_deref() {
                                let eff = if muted { 0 } else { volume };
                                if let Err(e) = self.music_preview.play_with_volume(fp, &key, eff, 0.0) {
                                    actions.push(ShortsAction::Status(format!("Preview failed: {e}"), true));
                                }
                            } else {
                                actions.push(ShortsAction::Status("ffplay not found for music preview.".to_string(), true));
                            }
                        }
                    }
                    let find_btn = egui::Button::new(
                        RichText::new("Find Music ->").strong().color(ACCENT),
                    );
                    if ui
                        .add(find_btn)
                        .on_hover_text("Open Music Library to search, preview, and pick a track for this Short")
                        .clicked()
                    {
                        self.music_preview.stop();
                        actions.push(ShortsAction::FindMusic);
                    }
                    if ui
                        .button("Browse...")
                        .on_hover_text("Pick any audio file from your computer")
                        .clicked()
                        && !cfg!(test)
                    {
                        let mut dlg = rfd::FileDialog::new()
                            .set_title("Choose background music for this Short")
                            .add_filter("Audio files", &["mp3", "wav", "flac", "m4a", "ogg", "aac", "opus"]);
                        if config.music_dir.is_dir() {
                            dlg = dlg.set_directory(&config.music_dir);
                        }
                        if let Some(p) = dlg.pick_file() {
                            self.music_path = Some(p);
                        }
                    }
                    if ui
                        .small_button("Refresh")
                        .on_hover_text("Rescan the Music Library folder for newly downloaded or added songs")
                        .clicked()
                    {
                        self.refresh_music_tracks(&config.music_dir, true);
                    }
                    if self.music_path.is_some()
                        && ui.small_button("Clear").on_hover_text("Remove the selected music").clicked()
                    {
                        self.music_preview.stop();
                        self.music_path = None;
                    }
                });

                ui.add_space(8.0);
                let inc = self.highlights.iter().filter(|h| h.included).count();
                let can_export = self.source.is_some()
                    && inc > 0
                    && !over
                    && !self.scanning
                    && !self.exporting
                    && !self.ai_busy;
                ui.horizontal_wrapped(|ui| {
                    if self.exporting {
                        if ui.button("Cancel Export").clicked() {
                            self.export_ctl.cancel();
                        }
                    } else if ui
                        .add_enabled(can_export, primary_cta("EXPORT YOUTUBE SHORT (1080x1920)", 280.0))
                        .clicked()
                    {
                        self.start_export(tools, config, detected_encoder);
                    }
                    ui.label(
                        RichText::new(format!("{inc} highlight(s) · {}", fmt_dur(total)))
                            .color(TEXT_MUTED),
                    );
                });

                if self.exporting || self.export_progress > 0.0 {
                    ui.add_space(6.0);
                    let pct = (self.export_progress.clamp(0.0, 1.0) * 100.0).round() as u32;
                    let stage = if self.export_status.is_empty() {
                        "Exporting YouTube Short (1080x1920)..."
                    } else {
                        &self.export_status
                    };
                    studio_progress_bar(
                        ui,
                        "shorts_export_progress",
                        Some(self.export_progress),
                        stage,
                        &format!("{pct}%"),
                    );
                }
                if let Some(e) = &self.export_error {
                    ui.label(RichText::new(e).color(COLOR_ERR));
                }
                if let Some(saved) = self.last_saved.clone() {
                    ui.add_space(6.0);
                    banner_frame(COLOR_OK).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            pill(ui, "SAVED", COLOR_OK);
                            ui.label(
                                RichText::new(
                                    saved
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("short.mp4"),
                                )
                                .strong(),
                            );
                            if ui.button("Play in Preview").clicked() {
                                self.player.load(
                                    saved.clone(),
                                    None,
                                    PreviewFraming::Original,
                                    tools,
                                    volume,
                                    muted,
                                    true,
                                );
                            }
                            let yt_btn = egui::Button::new(
                                RichText::new("Upload to YouTube")
                                    .strong()
                                    .color(Color32::BLACK),
                            )
                            .fill(ACCENT);
                            if ui.add(yt_btn).clicked() {
                                let credit = self
                                    .music_path
                                    .as_ref()
                                    .and_then(|p| crate::music::read_sidecar(p))
                                    .map(|m| m.attribution)
                                    .filter(|s| !s.trim().is_empty());
                                actions.push(ShortsAction::UploadToYouTube {
                                    path: saved.clone(),
                                    music_credit: credit,
                                });
                            }
                            if ui.button("Make Thumbnail").clicked() {
                                actions.push(ShortsAction::MakeThumbnail(saved.clone()));
                            }
                            if ui.button("Show in Explorer").clicked() {
                                reveal_file_in_explorer(&saved);
                            }
                            if ui.small_button("Dismiss").clicked() {
                                self.last_saved = None;
                            }
                        });
                    });
                }
            });
                });
            });

        actions
    }
}
