use crate::audio::{analyze_music_file, BeatAnalysis};
use crate::ffmpeg::{open_folder_in_explorer, probe_video, reveal_file_in_explorer};
use crate::library::{fmt_dur, human_size};
use crate::music::{
    cache_lookup, cache_store, download_track, import_audio_from_dir, import_local_track, license_badge,
    license_needs_credit, license_youtube_safe, load_bpm_cache, save_bpm_cache, scan_library,
    fmt_mss, live_filter_curated, parse_duration_input, search_music_with, sidecar_path,
    source_tier_label, user_downloads_dir, BpmCache, YOUTUBE_AUDIO_LIBRARY_URL,
    DurationInput, LibraryTrack, LengthMode, LicenseFilter, OnlineTrack,
    PreviewPlayer, SearchOutcome, ACTION_PRESETS, DEFAULT_PRESET, MusicSource, SearchOptions,
};

const PAGE_SIZE: usize = 50;
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use crate::theme::{
    banner_frame, card_frame, pill, row_frame, studio_progress_bar, ACCENT, COLOR_AI, COLOR_ERR,
    COLOR_INFO, COLOR_OK, COLOR_WARN, TEXT_MAIN, TEXT_MUTED,
};

pub enum MusicEvent {
    SearchDone {
        query: String,
        result: Result<SearchOutcome, String>,
    },
    DownloadProgress {
        id: String,
        done: u64,
        total: Option<u64>,
    },
    DownloadDone {
        id: String,
        title: String,
        result: Result<PathBuf, String>,
    },
    LibraryProbed {
        path: PathBuf,
        duration: Option<f64>,
        bpm: Option<f64>,
        beats: Option<usize>,
        beat_times: Option<Vec<f64>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicPickTarget {
    Stitcher,
    Shorts,
}

pub enum MusicAction {
    UseInStitcher {
        path: PathBuf,
        analysis: Option<BeatAnalysis>,
    },
    UseInShort {
        path: PathBuf,
    },
    Status(String, bool),
}

pub struct MusicUi {
    pub query: String,
    pub license: LicenseFilter,
    /// Live length filter text (seconds or m:ss).
    pub length_text: String,
    pub length_mode: LengthMode,
    pub filter_text: String,
    /// Indices into results that pass the live filters, in display order.
    filtered: Vec<usize>,
    filter_key: Option<(String, LengthMode, LicenseFilter, String, usize, bool)>,
    last_vol_apply: Option<std::time::Instant>,
    now_playing_label: String,
    last_valid_target: Option<f64>,
    fetching_more: bool,
    pub results: Vec<OnlineTrack>,
    pub visible_results: usize,
    pub searching: bool,
    pub search_notes: String,
    pub search_error: Option<String>,
    cancel: Arc<AtomicBool>,
    pub library: Vec<LibraryTrack>,
    pub bpm_cache: BpmCache,
    pub library_dir_scanned: Option<PathBuf>,
    analyzing: bool,
    analysis_pending: usize,
    downloading: Option<String>,
    download_progress: f32,
    preview: PreviewPlayer,
    tx: Sender<MusicEvent>,
    rx: Receiver<MusicEvent>,
    beat_times: std::collections::HashMap<PathBuf, Vec<f64>>,
    last_query: String,
    pub pick_target: Option<MusicPickTarget>,
    last_downloaded: Option<(PathBuf, String)>,
    pub source: MusicSource,
    /// Instrumental Only (default on).
    pub instrumental_only: bool,
    /// Filter AI Slop (default on).
    pub filter_ai: bool,
    autoloaded: bool,
}

impl MusicUi {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            query: String::new(),
            license: LicenseFilter::YoutubeSafe,
            length_text: String::new(),
            length_mode: LengthMode::AtLeastClosest,
            filter_text: String::new(),
            filtered: Vec::new(),
            filter_key: None,
            last_vol_apply: None,
            now_playing_label: String::new(),
            last_valid_target: None,
            fetching_more: false,
            results: Vec::new(),
            visible_results: PAGE_SIZE,
            searching: false,
            search_notes: String::new(),
            search_error: None,
            cancel: Arc::new(AtomicBool::new(false)),
            library: Vec::new(),
            bpm_cache: BpmCache::new(),
            library_dir_scanned: None,
            analyzing: false,
            analysis_pending: 0,
            downloading: None,
            download_progress: 0.0,
            preview: PreviewPlayer::new(),
            tx,
            rx,
            beat_times: std::collections::HashMap::new(),
            last_query: String::new(),
            pick_target: None,
            last_downloaded: None,
            source: MusicSource::CuratedAction,
            instrumental_only: true,
            filter_ai: true,
            autoloaded: false,
        }
    }

    /// Recompute the live-filtered view if any filter input or the pool changed.
    fn refresh_filtered(&mut self, curated_only: bool) {
        let parsed = parse_duration_input(&self.length_text);
        let target = match parsed {
            DurationInput::Empty => {
                self.last_valid_target = None;
                None
            }
            DurationInput::Valid(v) => {
                self.last_valid_target = Some(v);
                Some(v)
            }
            DurationInput::Invalid => self.last_valid_target,
        };
        let key = (
            self.length_text.clone(),
            self.length_mode,
            self.license,
            self.filter_text.clone(),
            self.results.len(),
            curated_only,
        );
        if self.filter_key.as_ref() == Some(&key) {
            return;
        }
        if self.filter_key.is_some() {
            self.visible_results = PAGE_SIZE;
        }
        self.filtered = live_filter_curated(
            &self.results,
            self.license,
            target,
            self.length_mode,
            &self.filter_text,
            curated_only,
        );
        self.filter_key = Some(key);
    }

    pub fn busy(&self) -> bool {
        self.searching || self.analyzing || self.downloading.is_some() || self.preview.playing_peek()
    }

    pub fn stop_preview(&mut self) {
        self.preview.stop();
    }

    pub fn refresh_library(&mut self, music_dir: &Path, ffmpeg_probe: Option<PathBuf>, ffmpeg: Option<PathBuf>) {
        self.library = scan_library(music_dir);
        self.bpm_cache = load_bpm_cache(music_dir);
        self.library_dir_scanned = Some(music_dir.to_path_buf());
        let mut to_analyze = Vec::new();
        for t in &mut self.library {
            if let Some(e) = cache_lookup(&self.bpm_cache, t) {
                t.bpm = Some(e.bpm);
                t.beats = Some(e.beats.len());
                if e.duration > 0.0 {
                    t.duration = Some(e.duration);
                }
                self.beat_times.insert(t.path.clone(), e.beats.clone());
            } else {
                to_analyze.push(t.clone());
            }
            if t.duration.is_none() {
                if let Some(d) = t.meta.as_ref().map(|m| m.duration).filter(|d| *d > 0.0) {
                    t.duration = Some(d);
                }
            }
        }
        if to_analyze.is_empty() {
            self.analyzing = false;
            return;
        }
        self.analyzing = true;
        self.analysis_pending = to_analyze.len();
        let tx = self.tx.clone();
        let dir = music_dir.to_path_buf();
        std::thread::spawn(move || {
            let mut cache = load_bpm_cache(&dir);
            for t in to_analyze {
                let mut duration = ffmpeg_probe
                    .as_ref()
                    .and_then(|fp| probe_video_duration(fp, &t.path));
                let analysis = ffmpeg
                    .as_ref()
                    .and_then(|ff| analyze_music_file(ff, &t.path).ok());
                if let Some(a) = &analysis {
                    if duration.is_none() && a.duration > 0.0 {
                        duration = Some(a.duration);
                    }
                    cache_store(
                        &mut cache,
                        &t,
                        a.bpm,
                        a.beats.clone(),
                        duration.unwrap_or(a.duration),
                    );
                }
                let _ = tx.send(MusicEvent::LibraryProbed {
                    path: t.path.clone(),
                    duration,
                    bpm: analysis.as_ref().map(|a| a.bpm),
                    beats: analysis.as_ref().map(|a| a.beats.len()),
                    beat_times: analysis.map(|a| a.beats),
                });
            }
            let _ = save_bpm_cache(&dir, &cache);
        });
    }

    fn start_search(&mut self, q: String) {
        let q = q.trim().to_string();
        if q.is_empty() {
            return;
        }
        if self.searching {
            // Cancel the in-flight search; its result is ignored because last_query changes.
            self.cancel.store(true, Ordering::Relaxed);
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.searching = true;
        self.search_error = None;
        self.last_query = q.clone();
        let cancel = self.cancel.clone();
        let tx = self.tx.clone();
        let opts = SearchOptions {
            source: self.source,
            instrumental_only: self.instrumental_only,
            filter_ai: self.filter_ai,
        };
        std::thread::spawn(move || {
            let result = search_music_with(&q, &opts, &cancel);
            let _ = tx.send(MusicEvent::SearchDone { query: q, result });
        });
    }

    fn start_download(&mut self, track: OnlineTrack, music_dir: PathBuf) {
        if self.downloading.is_some() {
            return;
        }
        self.downloading = Some(track.id.clone());
        self.download_progress = 0.0;
        let tx = self.tx.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        std::thread::spawn(move || {
            let id = track.id.clone();
            let id2 = id.clone();
            let tx2 = tx.clone();
            let result = download_track(
                &track,
                &music_dir,
                &move |done, total| {
                    let _ = tx2.send(MusicEvent::DownloadProgress {
                        id: id2.clone(),
                        done,
                        total,
                    });
                },
                &cancel,
            );
            let _ = tx.send(MusicEvent::DownloadDone {
                id,
                title: track.title.clone(),
                result,
            });
        });
    }

    pub fn poll(&mut self, music_dir: &Path, ffprobe: Option<PathBuf>, ffmpeg: Option<PathBuf>) -> Vec<MusicAction> {
        let mut actions = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                MusicEvent::SearchDone { query, result } => {
                    if query != self.last_query {
                        continue;
                    }
                    self.searching = false;
                    match result {
                        Ok(outcome) => {
                            let tracks = outcome.tracks;
                            let safe = tracks.iter().filter(|t| license_youtube_safe(&t.license)).count();
                            self.search_notes = format!(
                                "Loaded {} track(s) for \"{}\" ({} YouTube-safe). Sources: {}",
                                tracks.len(),
                                query,
                                safe,
                                outcome.notes.join(" | ")
                            );
                            self.fetching_more = false;
                            self.results = tracks;
                            self.visible_results = PAGE_SIZE;
                            self.filter_key = None;
                        }
                        Err(e) => {
                            self.search_error = Some(e);
                        }
                    }
                }
                MusicEvent::DownloadProgress { id, done, total } => {
                    if self.downloading.as_deref() == Some(id.as_str()) {
                        self.download_progress = match total {
                            Some(t) if t > 0 => (done as f32 / t as f32).clamp(0.0, 1.0),
                            _ => 0.0,
                        };
                    }
                }
                MusicEvent::DownloadDone { id: _, title, result } => {
                    self.downloading = None;
                    match result {
                        Ok(p) => {
                            self.last_downloaded = Some((p.clone(), title.clone()));
                            actions.push(MusicAction::Status(
                                format!(
                                    "Downloaded \"{}\" to {}",
                                    title,
                                    p.display()
                                ),
                                false,
                            ));
                            self.refresh_library(music_dir, ffprobe.clone(), ffmpeg.clone());
                        }
                        Err(e) => actions.push(MusicAction::Status(format!("Download failed: {e}"), true)),
                    }
                }
                MusicEvent::LibraryProbed {
                    path,
                    duration,
                    bpm,
                    beats,
                    beat_times,
                } => {
                    if let Some(t) = self.library.iter_mut().find(|t| t.path == path) {
                        if duration.is_some() {
                            t.duration = duration;
                        }
                        t.bpm = bpm;
                        t.beats = beats;
                    }
                    if let Some(b) = beat_times {
                        self.beat_times.insert(path, b);
                    }
                    self.analysis_pending = self.analysis_pending.saturating_sub(1);
                    if self.analysis_pending == 0 {
                        self.analyzing = false;
                    }
                }
            }
        }

        actions
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        music_dir: &Path,
        ffplay: Option<&Path>,
        ffprobe: Option<PathBuf>,
        ffmpeg: Option<PathBuf>,
        stitcher_total: Option<f64>,
        preview_volume: &mut u8,
        preview_muted: &mut bool,
        curated_only: &mut bool,
    ) -> (Vec<MusicAction>, bool) {
        let mut actions = self.poll(music_dir, ffprobe.clone(), ffmpeg.clone());
        let mut config_changed = false;
        if self.library_dir_scanned.as_deref() != Some(music_dir) {
            self.refresh_library(music_dir, ffprobe.clone(), ffmpeg.clone());
        }



        let playing = self.preview.playing();
        if let Some(err) = self.preview.take_error() {
            actions.push(MusicAction::Status(err, true));
            self.now_playing_label.clear();
        }
        if self.preview.is_active() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
        }
        let mut preview_toggle: Option<(String, String)> = None;
        let mut download_track_req: Option<OnlineTrack> = None;
        let mut copy_text: Option<String> = None;
        let mut delete_req: Option<PathBuf> = None;
        let mut reveal_req: Option<PathBuf> = None;
        let mut use_req: Option<PathBuf> = None;
        let mut use_short_req: Option<PathBuf> = None;

        egui::ScrollArea::vertical().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .id_salt("music_tab_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
        if let Some(target) = self.pick_target {
            let (badge, msg) = match target {
                MusicPickTarget::Stitcher => (
                    "CLIP STITCHER",
                    "Picking music for Clip Stitcher — click 'Use in Stitcher' on any downloaded track below (or download a new one).",
                ),
                MusicPickTarget::Shorts => (
                    "SHORTS REMIX",
                    "Picking music for Shorts Remix — click 'Use in Short' on any downloaded track below (or download a new one).",
                ),
            };
            banner_frame(ACCENT).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    pill(ui, badge, ACCENT);
                    ui.label(RichText::new(msg).size(12.0).color(TEXT_MAIN));
                    if ui.small_button("Dismiss").clicked() {
                        self.pick_target = None;
                    }
                });
            });
            ui.add_space(6.0);
        }

        if let Some((dl_path, dl_title)) = self.last_downloaded.clone() {
            banner_frame(COLOR_OK).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    pill(ui, "DOWNLOADED", COLOR_OK);
                    ui.label(RichText::new(&dl_title).strong().color(TEXT_MAIN));
                    let stitch_hl = self.pick_target != Some(MusicPickTarget::Shorts);
                    let short_hl = self.pick_target == Some(MusicPickTarget::Shorts);
                    let b_stitch = if stitch_hl {
                        egui::Button::new(RichText::new("Use in Stitcher").strong().color(Color32::BLACK)).fill(ACCENT)
                    } else {
                        egui::Button::new("Use in Stitcher")
                    };
                    if ui.add(b_stitch).clicked() {
                        use_req = Some(dl_path.clone());
                        self.last_downloaded = None;
                    }
                    let b_short = if short_hl {
                        egui::Button::new(RichText::new("Use in Short").strong().color(Color32::BLACK)).fill(ACCENT)
                    } else {
                        egui::Button::new("Use in Short")
                    };
                    if ui.add(b_short).clicked() {
                        use_short_req = Some(dl_path.clone());
                        self.last_downloaded = None;
                    }
                    if ui.small_button("Dismiss").clicked() {
                        self.last_downloaded = None;
                    }
                });
            });
            ui.add_space(6.0);
        }

        // Top header + Preview Volume bar
        card_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Music Library").size(17.0).strong().color(TEXT_MAIN));
                pill(ui, "Instrumental CC0 + CC-BY", COLOR_OK);
                ui.label(
                    RichText::new("Zero API keys - Incompetech (Kevin MacLeod), OpenGameArt & Jamendo instrumentals. No unverified archive uploads.")
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let is_playing = self.preview.playing().is_some();
                if is_playing {
                    pill(ui, "PLAYING", ACCENT);
                    if !self.now_playing_label.is_empty() {
                        ui.label(RichText::new(&self.now_playing_label).size(12.0).strong().color(TEXT_MAIN));
                    }
                    if ui.button("Stop").clicked() {
                        self.preview.stop();
                        self.now_playing_label.clear();
                    }
                } else {
                    pill(ui, "PREVIEW READY", COLOR_INFO);
                    ui.label(RichText::new("Click Preview on any track below").size(11.5).color(TEXT_MUTED));
                }

                ui.separator();

                let mute_label = if *preview_muted || *preview_volume == 0 { "Muted" } else { "Mute" };
                let mute_btn = if *preview_muted {
                    egui::Button::new(RichText::new(mute_label).strong().color(Color32::BLACK)).fill(COLOR_WARN)
                } else {
                    egui::Button::new(mute_label)
                };
                if ui.add(mute_btn).on_hover_text("Mute / unmute audio & video previews").clicked() {
                    *preview_muted = !*preview_muted;
                    config_changed = true;
                    let eff = if *preview_muted { 0 } else { *preview_volume };
                    self.preview.set_volume(eff);
                }

                ui.label(RichText::new("Volume:").size(12.0).color(TEXT_MUTED));
                let mut vol_f = *preview_volume as u32;
                let slider = ui.add(
                    egui::Slider::new(&mut vol_f, 0..=100)
                        .suffix("%")
                        .clamp_to_range(true),
                );
                if slider.changed() {
                    *preview_volume = vol_f.min(100) as u8;
                    if *preview_volume > 0 && *preview_muted {
                        *preview_muted = false;
                    }
                    config_changed = true;
                    let can_apply = self
                        .last_vol_apply
                        .map(|t| t.elapsed() >= std::time::Duration::from_millis(160))
                        .unwrap_or(true);
                    if can_apply || slider.drag_stopped() {
                        self.last_vol_apply = Some(std::time::Instant::now());
                        let eff = if *preview_muted { 0 } else { *preview_volume };
                        self.preview.set_volume(eff);
                    }
                }
                if slider.drag_stopped() {
                    let eff = if *preview_muted { 0 } else { *preview_volume };
                    self.preview.set_volume(eff);
                }
            });
        });
        ui.add_space(6.0);

        let mut do_search: Option<String> = None;
        let mut research = false;
        if !self.autoloaded {
            // Default view: fast, instrumental, copyright-clean action music right away.
            self.autoloaded = true;
            if self.results.is_empty() && !self.searching {
                self.query = DEFAULT_PRESET.to_string();
                do_search = Some(DEFAULT_PRESET.to_string());
            }
        }
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .desired_width(320.0)
                    .hint_text("Search music, e.g. synthwave"),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                do_search = Some(self.query.clone());
            }
            if ui
                .add_enabled(!self.searching, egui::Button::new(if self.searching { "Searching..." } else { "Search" }))
                .clicked()
            {
                do_search = Some(self.query.clone());
            }
        });
        ui.horizontal_wrapped(|ui| {
            for vibe in ACTION_PRESETS {
                let active = self.query.trim().eq_ignore_ascii_case(vibe);
                let b = if active {
                    egui::Button::new(RichText::new(vibe).strong().color(Color32::BLACK)).fill(ACCENT)
                } else {
                    egui::Button::new(vibe)
                };
                if ui.add(b).clicked() {
                    self.query = vibe.to_string();
                    do_search = Some(vibe.to_string());
                }
            }
        });
        if let Some(q) = do_search {
            self.start_search(q);
        } else if research && !self.last_query.is_empty() {
            let q = self.last_query.clone();
            self.start_search(q);
        }
        if let Some(e) = &self.search_error {
            ui.label(RichText::new(e).color(COLOR_ERR));
        } else if !self.search_notes.is_empty() {
            ui.label(RichText::new(&self.search_notes).size(11.0).color(TEXT_MUTED));
        }
        if self.searching {
            ui.add_space(4.0);
            studio_progress_bar(
                ui,
                "music_search_progress",
                None,
                "Searching copyright-free music libraries...",
                "Working",
            );
        }

        // ---------------- Live filter bar (instant, client-side) ----------------
        ui.add_space(4.0);
        let parsed = parse_duration_input(&self.length_text);
        card_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Live filter (instant):").strong().color(ACCENT))
                        .on_hover_text("Filters the tracks already loaded. Nothing is re-searched on the web.");
                    ui.label("Length:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.length_text)
                            .desired_width(80.0)
                            .hint_text("190 or 3:10"),
                    )
                    .on_hover_text("Type seconds (190) or minutes:seconds (3:10). Leave empty to show every length.");
                    if !self.length_text.is_empty()
                        && ui.small_button("x").on_hover_text("Clear length").clicked()
                    {
                        self.length_text.clear();
                    }
                    let match_btn = ui.add_enabled(
                        stitcher_total.map(|t| t > 0.0).unwrap_or(false),
                        egui::Button::new("Match Video"),
                    );
                    let match_btn = if stitcher_total.is_some() {
                        match_btn.on_hover_text("Use the current Clip Stitcher total length")
                    } else {
                        match_btn.on_disabled_hover_text("Add clips in the Clip Stitcher to use the video length")
                    };
                    if match_btn.clicked() {
                        if let Some(t) = stitcher_total {
                            self.length_text = fmt_mss(t);
                        }
                    }
                    ui.label("Mode:");
                    egui::ComboBox::from_id_salt("music_length_mode")
                        .selected_text(self.length_mode.label())
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            for m in LengthMode::ALL {
                                ui.selectable_value(&mut self.length_mode, m, m.label());
                            }
                        });
                    ui.label("License:");
                    egui::ComboBox::from_id_salt("music_license")
                        .selected_text(match self.license {
                            LicenseFilter::YoutubeSafe => "YouTube-Safe (CC0 + CC-BY)",
                            LicenseFilter::Cc0PublicDomain => "CC0 Only",
                            LicenseFilter::AllCc => "All CC",
                        })
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.license, LicenseFilter::YoutubeSafe, "YouTube-Safe (CC0 + CC-BY)");
                            ui.selectable_value(&mut self.license, LicenseFilter::Cc0PublicDomain, "CC0 Only (no credit needed)");
                            ui.selectable_value(&mut self.license, LicenseFilter::AllCc, "All CC (incl. NonCommercial / NoDerivs)");
                        });
                    ui.label("Source:");
                    let prev_source = self.source;
                    egui::ComboBox::from_id_salt("music_source")
                        .selected_text(self.source.label())
                        .width(230.0)
                        .show_ui(ui, |ui| {
                            for src in MusicSource::ALL {
                                ui.selectable_value(&mut self.source, src, src.label());
                            }
                        });
                    if self.source != prev_source {
                        research = true;
                    }
                    if ui
                        .checkbox(&mut self.instrumental_only, "Instrumental Only")
                        .on_hover_text("On by default. Hides songs with vocals: Jamendo tracks must carry Jamendo's own 'instrumental' tag, OpenGameArt tracks tagged vocal/lyrics/choir are hidden, and Incompetech pieces listing vocals/choir are hidden.")
                        .changed()
                    {
                        research = true;
                    }
                    if ui
                        .checkbox(&mut self.filter_ai, "Filter AI Slop")
                        .on_hover_text("On by default. Hides tracks whose title, artist, tags or description say AI-generated (Suno, Udio, 'AI music', ...). Incompetech and OpenGameArt are human-made catalogs.")
                        .changed()
                    {
                        research = true;
                    }
                    ui.label("Filter:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.filter_text)
                            .desired_width(120.0)
                            .hint_text("title / artist"),
                    );
                    if ui
                        .checkbox(curated_only, "Curated (Hide Low-Quality)")
                        .on_hover_text("Filter out podcasts, spoken word, sound effects, test uploads, and rank studio/curated tracks first")
                        .changed()
                    {
                        config_changed = true;
                    }
                });
                self.refresh_filtered(*curated_only);
                ui.horizontal_wrapped(|ui| {
                    if !self.results.is_empty() {
                        let mut desc = Vec::new();
                        if let Some(tg) = self.last_valid_target {
                            let t = fmt_mss(tg);
                            desc.push(match self.length_mode {
                                LengthMode::Around => format!("within 30s of {t}, closest first"),
                                m => format!(">= {t}, {}", m.short()),
                            });
                        }
                        let suffix = if desc.is_empty() { String::new() } else { format!(" ({})", desc.join(", ")) };
                        ui.label(
                            RichText::new(format!(
                                "Showing {} of {} loaded tracks{suffix}",
                                self.filtered.len(),
                                self.results.len()
                            ))
                            .strong(),
                        );
                    }
                    if parsed == DurationInput::Invalid {
                        let hint = match self.last_valid_target {
                            Some(t) => format!("Length not recognized yet - still using {}. Try 190 or 3:10.", fmt_mss(t)),
                            None => "Length not recognized yet. Try 190 or 3:10.".to_string(),
                        };
                        ui.label(RichText::new(hint).size(11.0).color(ACCENT));
                    }
                });
            });
        if self.license == LicenseFilter::AllCc {
            ui.label(
                RichText::new("Note: NonCommercial (NC) tracks are not safe for monetized YouTube videos. NoDerivs (ND) tracks should not be remixed.")
                    .size(11.0)
                    .color(ACCENT),
            );
        }
        if self.downloading.is_some() {
            ui.add_space(4.0);
            let frac = (self.download_progress > 0.0).then_some(self.download_progress);
            let right = frac
                .map(|f| format!("{:.0}%", f * 100.0))
                .unwrap_or_else(|| "Downloading".to_string());
            studio_progress_bar(
                ui,
                "music_download_progress",
                frac,
                "Downloading track to Music Library...",
                &right,
            );
        }

        // NOTE: preview_toggle / download_track_req / copy_text are declared once, before the
        // outer scroll area. Re-declaring them here used to shadow the outer variables, so
        // Preview / Play / Download / Credit clicks were silently dropped (fixed in v0.4.1).
        let playing = self.preview.playing();

        let avail = ui.available_height();
        egui::ScrollArea::vertical().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .id_salt("music_results")
            .max_height((avail * 0.48).max(140.0))
            .show(ui, |ui| {
                if self.results.is_empty() && !self.searching {
                    ui.label(RichText::new("Pick a vibe or type a search to find fast, instrumental, copyright-clean music.").color(TEXT_MUTED));
                } else if !self.results.is_empty() && self.filtered.is_empty() {
                    ui.label(RichText::new("No loaded tracks match these filters. Try a shorter length, another mode, another source, or turning off Instrumental Only.").color(TEXT_MUTED));
                }
                let shown: Vec<OnlineTrack> = self
                    .filtered
                    .iter()
                    .take(self.visible_results)
                    .map(|&i| self.results[i].clone())
                    .collect();
                for (i, t) in shown.iter().enumerate() {
                    let t = t.clone();
                    row_frame(i % 2 == 1).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let is_playing = playing.as_deref() == Some(t.audio_url.as_str());
                            let pbtn = if is_playing {
                                egui::Button::new(RichText::new("Stop").strong().color(Color32::BLACK)).fill(ACCENT)
                            } else {
                                egui::Button::new("Preview")
                            };
                            if ui.add(pbtn).clicked() {
                                preview_toggle = Some((t.audio_url.clone(), t.title.clone()));
                            }
                            let dl_busy = self.downloading.is_some();
                            if ui.add_enabled(!dl_busy, egui::Button::new("Download")).clicked() {
                                download_track_req = Some(t.clone());
                            }
                            if license_needs_credit(&t.license) && ui.small_button("Credit").on_hover_text("Copy YouTube credit line").clicked() {
                                copy_text = Some(t.credit());
                            }
                            let tier = source_tier_label(&t.source);
                            let tier_color = match tier {
                                "Studio" => COLOR_AI,
                                "Curated" | "Game OST" | "Jamendo" => COLOR_INFO,
                                _ => TEXT_MUTED,
                            };
                            pill(ui, tier, tier_color);
                            let badge = license_badge(&t.license, &t.license_version);
                            let badge_color = if license_youtube_safe(&t.license) { COLOR_OK } else { COLOR_WARN };
                            pill(ui, &badge, badge_color);
                            pill(ui, &fmt_dur(t.duration), COLOR_INFO);
                            if t.instrumental {
                                pill(ui, "Instrumental", COLOR_OK);
                            }
                            if t.bpm >= 60.0 && t.source == "Incompetech" {
                                pill(ui, &format!("{:.0} BPM", t.bpm), COLOR_INFO);
                            }
                            ui.label(RichText::new(&t.title).strong().color(TEXT_MAIN));
                            if !t.artist.is_empty() {
                                ui.label(RichText::new(format!("— {}", t.artist)).color(TEXT_MUTED));
                            }
                        });
                    });
                }
            });
        ui.horizontal_wrapped(|ui| {
            if self.filtered.len() > self.visible_results {
                if ui
                    .button(format!(
                        "Show More (showing {} of {})",
                        self.visible_results,
                        self.filtered.len()
                    ))
                    .clicked()
                {
                    self.visible_results += PAGE_SIZE;
                }
            }
        });

        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("Local Library ({})  {}", self.library.len(), music_dir.display()))
                    .strong()
                    .color(ACCENT),
            );
            if ui.button("Refresh").clicked() {
                self.refresh_library(music_dir, ffprobe.clone(), ffmpeg.clone());
            }
            if ui.button("Import Local Track...").clicked() {
                if let Some(files) = rfd::FileDialog::new()
                    .set_title("Import music into library")
                    .add_filter("Audio files", &["mp3", "wav", "flac", "ogg", "m4a", "opus"])
                    .pick_files()
                {
                    let mut n = 0;
                    for f in files {
                        match import_local_track(&f, music_dir) {
                            Ok(_) => n += 1,
                            Err(e) => actions.push(MusicAction::Status(e, true)),
                        }
                    }
                    if n > 0 {
                        actions.push(MusicAction::Status(format!("Imported {n} track(s)."), false));
                    }
                    self.refresh_library(music_dir, ffprobe.clone(), ffmpeg.clone());
                }
            }
            if ui
                .button("Open YouTube Audio Library")
                .on_hover_text("Opens YouTube Studio Audio Library in your browser. Download MP3s there, then click 'Import from Downloads' to pull them straight into your library.")
                .clicked()
            {
                crate::youtube::open_url_in_browser(YOUTUBE_AUDIO_LIBRARY_URL);
                actions.push(MusicAction::Status(
                    "Opened YouTube Audio Library in browser — download tracks, then click 'Import from Downloads'.".to_string(),
                    false,
                ));
            }
            if ui
                .button("Import from Downloads")
                .on_hover_text("Scans your Downloads folder for new audio files (.mp3, .wav, .ogg, .flac, .m4a), copies them into your Music Library, and analyzes BPM.")
                .clicked()
            {
                match user_downloads_dir() {
                    Some(dl_dir) => {
                        let res = import_audio_from_dir(&dl_dir, music_dir);
                        for err in &res.errors {
                            actions.push(MusicAction::Status(err.clone(), true));
                        }
                        if !res.imported.is_empty() {
                            let n = res.imported.len();
                            let plural = if n == 1 { "track" } else { "tracks" };
                            actions.push(MusicAction::Status(
                                format!("Imported {n} {plural} from Downloads into your Music Library."),
                                false,
                            ));
                            self.refresh_library(music_dir, ffprobe.clone(), ffmpeg.clone());
                        } else if res.errors.is_empty() {
                            let msg = if res.skipped_existing > 0 {
                                format!(
                                    "No new audio files found in Downloads ({} already in library).",
                                    res.skipped_existing
                                )
                            } else {
                                "No new audio files found in Downloads.".to_string()
                            };
                            actions.push(MusicAction::Status(msg, false));
                        }
                    }
                    None => {
                        actions.push(MusicAction::Status(
                            "Could not locate your Downloads folder.".to_string(),
                            true,
                        ));
                    }
                }
            }
            if ui.button("Open Music Folder").clicked() {
                open_folder_in_explorer(music_dir);
            }
            if self.analyzing {
                ui.label(RichText::new("Analyzing BPM...").color(TEXT_MUTED));
            }
            if playing.is_some() && ui.button("Stop Playback").clicked() {
                self.preview.stop();
            }
        });

        // delete_req / reveal_req are declared once before the outer scroll area (see note above).
        egui::ScrollArea::vertical().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .id_salt("music_library")
            .show(ui, |ui| {
                if self.library.is_empty() {
                    ui.label(RichText::new("No tracks in the music folder yet. Download one above or import a local track.").color(TEXT_MUTED));
                }
                for t in &self.library {
                    ui.horizontal(|ui| {
                        let key = t.path.to_string_lossy().to_string();
                        let is_playing = playing.as_deref() == Some(key.as_str());
                        if ui.button(if is_playing { "Stop" } else { "Play" }).clicked() {
                            preview_toggle = Some((key.clone(), t.file_name.clone()));
                        }
                        let stitch_primary = self.pick_target != Some(MusicPickTarget::Shorts);
                        let short_primary = self.pick_target == Some(MusicPickTarget::Shorts);
                        let use_btn = if stitch_primary {
                            egui::Button::new(RichText::new("Use in Stitcher").strong().color(Color32::BLACK)).fill(ACCENT)
                        } else {
                            egui::Button::new("Use in Stitcher")
                        };
                        if ui.add(use_btn).clicked() {
                            use_req = Some(t.path.clone());
                        }
                        let short_btn = if short_primary {
                            egui::Button::new(RichText::new("Use in Short").strong().color(Color32::BLACK)).fill(ACCENT)
                        } else {
                            egui::Button::new("Use in Short")
                        };
                        if ui.add(short_btn).clicked() {
                            use_short_req = Some(t.path.clone());
                        }
                        if let Some(meta) = &t.meta {
                            if license_needs_credit(&meta.license) && ui.button("Copy Credit").clicked() {
                                copy_text = Some(if meta.attribution.is_empty() {
                                    crate::music::credit_line(&meta.title, &meta.artist, &meta.license, &meta.license_version, &meta.page_url)
                                } else {
                                    meta.attribution.clone()
                                });
                            }
                        }
                        if ui.small_button("Show").clicked() {
                            reveal_req = Some(t.path.clone());
                        }
                        if ui.small_button("Delete").clicked() {
                            delete_req = Some(t.path.clone());
                        }
                        let title = t
                            .meta
                            .as_ref()
                            .map(|m| {
                                if m.artist.is_empty() {
                                    m.title.clone()
                                } else {
                                    format!("{} - {}", m.artist, m.title)
                                }
                            })
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| t.file_name.clone());
                        ui.label(RichText::new(title).strong());
                        ui.label(
                            RichText::new(t.duration.map(fmt_dur).unwrap_or_else(|| "...".into()))
                                .monospace()
                                .color(TEXT_MUTED),
                        );
                        let lic = t
                            .meta
                            .as_ref()
                            .map(|m| m.license_badge.clone())
                            .unwrap_or_else(|| "Local file".into());
                        ui.label(RichText::new(lic).color(COLOR_OK));
                        let bpm = match (t.bpm, t.beats) {
                            (Some(b), Some(n)) => format!("{b:.1} BPM, {n} beats"),
                            _ if self.analyzing => "BPM...".into(),
                            _ => "BPM -".into(),
                        };
                        ui.label(RichText::new(bpm).color(TEXT_MUTED));
                        ui.label(RichText::new(human_size(t.size)).size(10.0).color(TEXT_MUTED));
                    });
                }
            });

            }); // end music_tab_scroll

        if let Some((target, label)) = preview_toggle {
            if playing.as_deref() == Some(target.as_str()) {
                self.preview.stop();
                self.now_playing_label.clear();
            } else if let Some(fp) = ffplay {
                let eff_vol = if *preview_muted { 0 } else { *preview_volume };
                match self.preview.play_with_volume(fp, &target, eff_vol, 0.0) {
                    Ok(()) => self.now_playing_label = label,
                    Err(e) => actions.push(MusicAction::Status(e, true)),
                }
            } else {
                actions.push(MusicAction::Status(
                    "ffplay was not found, so previews can't play. Install FFmpeg (includes ffplay).".into(),
                    true,
                ));
            }
        }
        if let Some(t) = download_track_req {
            self.start_download(t, music_dir.to_path_buf());
        }
        if let Some(text) = copy_text {
            ui.ctx().copy_text(text);
            actions.push(MusicAction::Status("Credit copied to clipboard.".into(), false));
        }
        if let Some(p) = reveal_req {
            reveal_file_in_explorer(&p);
        }
        if let Some(p) = delete_req {
            self.preview.stop();
            match std::fs::remove_file(&p) {
                Ok(_) => {
                    let _ = std::fs::remove_file(sidecar_path(&p));
                    actions.push(MusicAction::Status(
                        format!("Deleted {}", p.file_name().and_then(|s| s.to_str()).unwrap_or("track")),
                        false,
                    ));
                    self.refresh_library(music_dir, ffprobe.clone(), ffmpeg.clone());
                }
                Err(e) => actions.push(MusicAction::Status(format!("Could not delete: {e}"), true)),
            }
        }
        if let Some(p) = use_req {
            self.pick_target = None;
            self.preview.stop();
            let analysis = self.beat_times.get(&p).map(|beats| {
                let bpm = self
                    .library
                    .iter()
                    .find(|t| t.path == p)
                    .and_then(|t| t.bpm)
                    .unwrap_or(120.0);
                let duration = self
                    .library
                    .iter()
                    .find(|t| t.path == p)
                    .and_then(|t| t.duration)
                    .unwrap_or(0.0);
                BeatAnalysis {
                    bpm,
                    beats: beats.clone(),
                    duration,
                }
            });
            actions.push(MusicAction::UseInStitcher { path: p, analysis });
        }
        if let Some(p) = use_short_req {
            self.pick_target = None;
            self.preview.stop();
            actions.push(MusicAction::UseInShort { path: p });
        }
        (actions, config_changed)
    }
}

impl PreviewPlayer {
    fn playing_peek(&self) -> bool {
        false
    }
}

fn probe_video_duration(ffprobe: &Path, path: &Path) -> Option<f64> {
    // probe_video requires a video stream; audio-only files need format duration.
    if let Ok(info) = probe_video(ffprobe, path) {
        if info.duration > 0.0 {
            return Some(info.duration);
        }
    }
    let out = crate::ffmpeg::cmd_no_window(ffprobe)
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"])
        .arg(path)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().ok()
}

// silence unused import warning if any
#[allow(dead_code)]
fn _unused(_: &Mutex<()>) {}
