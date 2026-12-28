//! YouTube Studio Upload tab UI:
//! - Zero-Setup Fast Path (Copy Metadata & Open YouTube Studio + Explorer reveal)
//! - Direct YouTube Data API v3 Upload (OAuth 2.0 loopback + 8 MiB resumable upload + thumbnail)

use crate::config::AppConfig;
use crate::ffmpeg::reveal_file_in_explorer;
use crate::library::{fmt_dur, human_size, CompiledVideoEntry, SavedThumbEntry};
use crate::theme::{
    banner_frame, card_frame, draw_scroll_overflow_cue, elevated_card_frame, format_eta, pill,
    primary_cta, secondary_button, step_header, studio_progress_bar, ACCENT, COLOR_AI, COLOR_ERR,
    COLOR_INFO, COLOR_OK, COLOR_WARN, TEXT_MAIN, TEXT_MUTED,
};
use crate::youtube::{
    add_one_day_schedule, default_future_local_schedule, default_title_from_path,
    detect_matching_thumbnail, format_clipboard_bundle, format_description, generate_offline_seo,
    generate_seo_with_fallback, open_url_in_browser, parse_and_clamp_tags, parse_local_schedule,
    raw_tags_char_count, run_oauth_sign_in, title_parrots_filename, upload_video_resumable,
    OAuthSignInResult, SeoSuggestion, UploadMetadata, UploadProgress, UploadSuccess,
    GOOGLE_CLOUD_YOUTUBE_API_URL, POPULAR_GAME_PRESETS, YOUTUBE_CATEGORIES, YOUTUBE_PRIVACIES,
    YOUTUBE_STUDIO_UPLOAD_URL, YOUTUBE_TAGS_MAX_CHARS, YOUTUBE_TITLE_MAX_CHARS,
};
use eframe::egui::{self, Color32, RichText};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

pub enum YouTubeAction {
    Status(String, bool),
    ConfigChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadTarget {
    Main,
    Short,
}

#[derive(Debug, Clone)]
enum ItemUploadState {
    Idle,
    Uploading,
    Succeeded(UploadSuccess),
    Failed(String),
}

enum YtEvent {
    OAuthFinished(Result<OAuthSignInResult, String>),
    UploadProgress(UploadTarget, UploadProgress),
    UploadFinished(UploadTarget, Result<UploadSuccess, String>),
    BatchDone,
    SeoFinished(SeoSuggestion),
}

pub struct YouTubeUi {
    tx: Sender<YtEvent>,
    rx: Receiver<YtEvent>,

    // Selected media
    video_path: Option<PathBuf>,
    thumbnail_path: Option<PathBuf>,

    // Metadata
    title: String,
    description: String,
    chapters: String,
    include_chapters: bool,
    tags_csv: String,
    music_credit: String,
    is_short: bool,

    // Game-aware Title & SEO Tag suggestions
    suggested_titles: Vec<String>,
    seo_busy: bool,
    seo_note: String,

    // OAuth & setup state (Client ID & Secret are ALWAYS masked)
    show_setup_guide: bool,
    signing_in: bool,
    oauth_cancel: Arc<AtomicBool>,
    auth_error: Option<String>,

    // Upload state
    uploading: bool,
    upload_cancel: Arc<AtomicBool>,
    upload_bytes_sent: u64,
    upload_total_bytes: u64,
    upload_speed_bps: f64,
    upload_fraction: f32,
    upload_eta_secs: Option<f64>,
    upload_stage: String,
    upload_error: Option<String>,
    last_success: Option<UploadSuccess>,

    // Scheduled publish (main video)
    schedule_enabled: bool,
    schedule_date: String,
    schedule_time: String,

    // Paired Companion Short state
    short_video_path: Option<PathBuf>,
    short_thumbnail_path: Option<PathBuf>,
    short_include_in_upload: bool,
    short_inherit_metadata: bool,
    short_title: String,
    short_description: String,
    short_tags_csv: String,
    short_privacy: String,
    short_schedule_enabled: bool,
    short_schedule_plus_one_day: bool,
    short_schedule_date: String,
    short_schedule_time: String,
    main_item_state: ItemUploadState,
    short_item_state: ItemUploadState,
    active_upload_target: Option<UploadTarget>,

    // Connected metadata sync with Thumbnail Maker (non-destructive)
    user_edited_title: bool,
    user_edited_tags: bool,
    user_edited_description: bool,
    pending_sync_title: Option<String>,
    pending_sync_tags: Option<String>,
    pending_sync_description: Option<String>,
}

impl YouTubeUi {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            video_path: None,
            thumbnail_path: None,
            title: String::new(),
            description: String::new(),
            chapters: String::new(),
            include_chapters: true,
            tags_csv: String::new(),
            music_credit: String::new(),
            is_short: false,
            suggested_titles: Vec::new(),
            seo_busy: false,
            seo_note: String::new(),
            show_setup_guide: false,
            signing_in: false,
            oauth_cancel: Arc::new(AtomicBool::new(false)),
            auth_error: None,
            uploading: false,
            upload_cancel: Arc::new(AtomicBool::new(false)),
            upload_bytes_sent: 0,
            upload_total_bytes: 0,
            upload_speed_bps: 0.0,
            upload_fraction: 0.0,
            upload_eta_secs: None,
            upload_stage: String::new(),
            upload_error: None,
            last_success: None,
            schedule_enabled: false,
            schedule_date: default_future_local_schedule().0,
            schedule_time: default_future_local_schedule().1,
            short_video_path: None,
            short_thumbnail_path: None,
            short_include_in_upload: true,
            short_inherit_metadata: true,
            short_title: String::new(),
            short_description: String::new(),
            short_tags_csv: String::new(),
            short_privacy: String::new(),
            short_schedule_enabled: false,
            short_schedule_plus_one_day: true,
            short_schedule_date: default_future_local_schedule().0,
            short_schedule_time: default_future_local_schedule().1,
            main_item_state: ItemUploadState::Idle,
            short_item_state: ItemUploadState::Idle,
            active_upload_target: None,
            user_edited_title: false,
            user_edited_tags: false,
            user_edited_description: false,
            pending_sync_title: None,
            pending_sync_tags: None,
            pending_sync_description: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.signing_in || self.uploading || self.seo_busy
    }

    /// Automatically attach a freshly saved thumbnail from Thumbnail Maker.
    pub fn set_thumbnail(&mut self, thumb_path: PathBuf) {
        self.thumbnail_path = Some(thumb_path);
    }

    /// Attach a freshly saved 9:16 companion Short thumbnail from Thumbnail Maker.
    pub fn set_short_thumbnail(&mut self, thumb_path: PathBuf) {
        self.short_thumbnail_path = Some(thumb_path);
    }

    /// Current upload title / tags / description for sharing back with Thumbnail Maker.
    pub fn current_title(&self) -> &str {
        &self.title
    }
    pub fn current_tags(&self) -> &str {
        &self.tags_csv
    }
    pub fn current_description(&self) -> &str {
        &self.description
    }

    /// Sync metadata from Thumbnail Maker without silently overwriting text the user
    /// manually typed on the YouTube Upload page.
    pub fn sync_from_thumbnail_maker(
        &mut self,
        title: Option<&str>,
        tags: Option<&str>,
        description: Option<&str>,
    ) {
        if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
            if !self.user_edited_title || self.title.trim().is_empty() {
                self.title = t.to_string();
                self.pending_sync_title = None;
            } else if self.title.trim() != t {
                self.pending_sync_title = Some(t.to_string());
            }
        }
        if let Some(tg) = tags.map(str::trim).filter(|s| !s.is_empty()) {
            if !self.user_edited_tags || self.tags_csv.trim().is_empty() {
                self.tags_csv = tg.to_string();
                self.pending_sync_tags = None;
            } else if self.tags_csv.trim() != tg {
                self.pending_sync_tags = Some(tg.to_string());
            }
        }
        if let Some(d) = description.map(str::trim).filter(|s| !s.is_empty()) {
            if !self.user_edited_description || self.description.trim().is_empty() {
                self.description = d.to_string();
                self.pending_sync_description = None;
            } else if self.description.trim() != d {
                self.pending_sync_description = Some(d.to_string());
            }
        }
    }

    /// Load a paired Main 16:9 video + Companion 9:16 Short together.
    pub fn load_paired_videos(
        &mut self,
        main_video: PathBuf,
        companion_short: PathBuf,
        suggested_title: Option<String>,
        suggested_tags: Option<String>,
        music_credit: Option<String>,
    ) {
        self.load_video(main_video, false, suggested_title, suggested_tags, music_credit);
        self.attach_companion_short(companion_short);
    }

    fn attach_companion_short(&mut self, short_path: PathBuf) {
        self.short_thumbnail_path = detect_matching_thumbnail(&short_path);
        self.short_video_path = Some(short_path);
        self.short_include_in_upload = true;
        self.short_inherit_metadata = true;
        self.short_item_state = ItemUploadState::Idle;
    }

    fn check_auto_pair(&mut self, video_path: &std::path::Path) {
        if let Some(pair) = crate::pairing::load_pair_for_video(video_path) {
            if pair.main_video == video_path {
                self.attach_companion_short(pair.companion_short);
            } else if pair.companion_short == video_path {
                // User opened the Short directly — promote main + keep short paired
                self.thumbnail_path = detect_matching_thumbnail(&pair.main_video);
                self.video_path = Some(pair.main_video.clone());
                self.is_short = false;
                self.chapters = crate::chapters::load_chapters_sidecar(&pair.main_video).unwrap_or_default();
                self.attach_companion_short(pair.companion_short);
            }
        } else {
            self.short_video_path = None;
            self.short_thumbnail_path = None;
            self.short_item_state = ItemUploadState::Idle;
        }
    }

    /// Pre-load a video into the YouTube Upload tab from Stitcher, Shorts Remix, or My Videos.
    pub fn load_video(
        &mut self,
        video_path: PathBuf,
        is_short: bool,
        suggested_title: Option<String>,
        suggested_tags: Option<String>,
        music_credit: Option<String>,
    ) {
        self.thumbnail_path = detect_matching_thumbnail(&video_path);
        self.title = suggested_title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| default_title_from_path(&video_path));
        if let Some(tags) = suggested_tags {
            if !tags.trim().is_empty() {
                self.tags_csv = tags;
            }
        }
        if let Some(credit) = music_credit {
            self.music_credit = credit;
        }
        self.is_short = is_short
            || video_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase().contains("short"))
                .unwrap_or(false);
        self.chapters = if self.is_short {
            String::new()
        } else {
            crate::chapters::load_chapters_sidecar(&video_path).unwrap_or_default()
        };
        let vp_for_pair = video_path.clone();
        self.video_path = Some(video_path);
        self.upload_error = None;
        self.last_success = None;
        self.main_item_state = ItemUploadState::Idle;
        self.short_item_state = ItemUploadState::Idle;
        self.user_edited_title = false;
        self.user_edited_tags = false;
        self.user_edited_description = false;
        self.pending_sync_title = None;
        self.pending_sync_tags = None;
        self.pending_sync_description = None;
        self.check_auto_pair(&vp_for_pair);
    }

    /// Explicitly set chapters text (e.g. immediately after stitching).
    pub fn set_chapters(&mut self, chapters: String) {
        if !chapters.trim().is_empty() {
            self.chapters = chapters;
        }
    }

    fn effective_description(&self) -> String {
        crate::chapters::merge_description_with_chapters(
            &self.description,
            &self.chapters,
            self.include_chapters && !self.is_short,
        )
    }

    fn main_publish_at(&self) -> Result<Option<String>, String> {
        if !self.schedule_enabled {
            return Ok(None);
        }
        parse_local_schedule(&self.schedule_date, &self.schedule_time).map(Some)
    }

    fn short_publish_at(&self) -> Result<Option<String>, String> {
        if !self.short_schedule_enabled {
            return Ok(None);
        }
        if self.short_schedule_plus_one_day && self.schedule_enabled {
            let (d, t) = add_one_day_schedule(&self.schedule_date, &self.schedule_time)?;
            parse_local_schedule(&d, &t).map(Some)
        } else {
            parse_local_schedule(&self.short_schedule_date, &self.short_schedule_time).map(Some)
        }
    }

    fn current_metadata(&self, config: &AppConfig) -> UploadMetadata {
        let publish_at = self.main_publish_at().ok().flatten();
        UploadMetadata {
            title: self.title.clone(),
            description: self.effective_description(),
            tags_csv: self.tags_csv.clone(),
            category_id: config.youtube_default_category.clone(),
            privacy_status: if publish_at.is_some() {
                "private".to_string()
            } else {
                config.youtube_default_privacy.clone()
            },
            is_short: self.is_short,
            music_credit: self.music_credit.clone(),
            publish_at,
        }
    }

    fn companion_short_metadata(&self, config: &AppConfig) -> UploadMetadata {
        let publish_at = self.short_publish_at().ok().flatten();
        let title = if self.short_inherit_metadata || self.short_title.trim().is_empty() {
            self.title.clone()
        } else {
            self.short_title.clone()
        };
        let description = if self.short_inherit_metadata || self.short_description.trim().is_empty() {
            self.description.clone()
        } else {
            self.short_description.clone()
        };
        let tags_csv = if self.short_inherit_metadata || self.short_tags_csv.trim().is_empty() {
            self.tags_csv.clone()
        } else {
            self.short_tags_csv.clone()
        };
        let privacy_status = if publish_at.is_some() {
            "private".to_string()
        } else if self.short_inherit_metadata || self.short_privacy.trim().is_empty() {
            config.youtube_default_privacy.clone()
        } else {
            self.short_privacy.clone()
        };
        UploadMetadata {
            title,
            description,
            tags_csv,
            category_id: config.youtube_default_category.clone(),
            privacy_status,
            is_short: true,
            music_credit: self.music_credit.clone(),
            publish_at,
        }
    }

    fn start_upload_items(
        &mut self,
        config: &AppConfig,
        upload_main: bool,
        upload_short: bool,
    ) {
        let mut queue: Vec<(UploadTarget, PathBuf, Option<PathBuf>, UploadMetadata)> = Vec::new();
        if upload_main {
            if let Some(vp) = self.video_path.clone().filter(|p| p.is_file()) {
                self.main_item_state = ItemUploadState::Uploading;
                queue.push((
                    UploadTarget::Main,
                    vp,
                    self.thumbnail_path.clone(),
                    self.current_metadata(config),
                ));
            }
        }
        if upload_short {
            if let Some(sp) = self.short_video_path.clone().filter(|p| p.is_file()) {
                self.short_item_state = ItemUploadState::Uploading;
                queue.push((
                    UploadTarget::Short,
                    sp,
                    self.short_thumbnail_path.clone(),
                    self.companion_short_metadata(config),
                ));
            }
        }
        if queue.is_empty() {
            return;
        }

        self.uploading = true;
        self.upload_error = None;
        self.upload_bytes_sent = 0;
        self.upload_total_bytes = std::fs::metadata(&queue[0].1).map(|m| m.len()).unwrap_or(0);
        self.upload_speed_bps = 0.0;
        self.upload_fraction = 0.01;
        self.upload_eta_secs = None;
        self.upload_stage = "Starting upload...".to_string();
        self.upload_cancel = Arc::new(AtomicBool::new(false));
        self.active_upload_target = Some(queue[0].0);

        let cancel = self.upload_cancel.clone();
        let cid = config.youtube_client_id.clone();
        let csec = config.youtube_client_secret.clone();
        let rtok = config.youtube_refresh_token.clone();
        let tx = self.tx.clone();

        std::thread::spawn(move || {
            for (target, vp, thumb, meta) in queue {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(YtEvent::UploadFinished(
                        target,
                        Err("Upload cancelled.".to_string()),
                    ));
                    continue;
                }
                let tx_prog = tx.clone();
                let res = upload_video_resumable(
                    &cid,
                    &csec,
                    &rtok,
                    &vp,
                    thumb.as_deref(),
                    &meta,
                    &cancel,
                    move |p| {
                        let _ = tx_prog.send(YtEvent::UploadProgress(target, p));
                    },
                );
                let _ = tx.send(YtEvent::UploadFinished(target, res));
            }
            let _ = tx.send(YtEvent::BatchDone);
        });
    }

    fn poll(&mut self, config: &mut AppConfig) -> Vec<YouTubeAction> {
        let mut actions = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                YtEvent::OAuthFinished(res) => {
                    self.signing_in = false;
                    match res {
                        Ok(signed) => {
                            config.youtube_refresh_token = signed.refresh_token;
                            config.youtube_channel_name = signed.channel_name.clone();
                            config.save();
                            self.auth_error = None;
                            actions.push(YouTubeAction::ConfigChanged);
                            actions.push(YouTubeAction::Status(
                                format!("Connected YouTube channel: {}", signed.channel_name),
                                false,
                            ));
                        }
                        Err(e) => {
                            self.auth_error = Some(e.clone());
                            actions.push(YouTubeAction::Status(e, true));
                        }
                    }
                }
                YtEvent::UploadProgress(target, p) => {
                    self.active_upload_target = Some(target);
                    self.upload_bytes_sent = p.bytes_sent;
                    self.upload_total_bytes = p.total_bytes;
                    self.upload_speed_bps = p.speed_bps;
                    self.upload_fraction = p.fraction;
                    self.upload_eta_secs = p.eta_secs;
                    self.upload_stage = p.stage;
                }
                YtEvent::SeoFinished(seo) => {
                    self.seo_busy = false;
                    self.suggested_titles = seo.titles.clone();
                    let fname = self
                        .video_path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    if let Some(first) = seo.titles.first() {
                        if self.title.trim().is_empty() || title_parrots_filename(&self.title, fname) {
                            self.title = first.clone();
                        }
                    }
                    if !seo.tags_csv.trim().is_empty() {
                        self.tags_csv = seo.tags_csv;
                    }
                    self.seo_note = if seo.used_ai {
                        "AI generated 4 title picks & 500-char SEO tags.".to_string()
                    } else {
                        "Generated 4 game-aware title picks & 500-char SEO tags.".to_string()
                    };
                    actions.push(YouTubeAction::Status(self.seo_note.clone(), false));
                }
                YtEvent::UploadFinished(target, res) => {
                    let label = match target {
                        UploadTarget::Main => "Main video",
                        UploadTarget::Short => "Companion Short",
                    };
                    match res {
                        Ok(ok) => {
                            let msg = format!(
                                "{label} uploaded! Video ID: {} ({})",
                                ok.video_id, ok.privacy_status
                            );
                            match target {
                                UploadTarget::Main => {
                                    self.main_item_state = ItemUploadState::Succeeded(ok.clone());
                                    self.last_success = Some(ok);
                                }
                                UploadTarget::Short => {
                                    self.short_item_state = ItemUploadState::Succeeded(ok);
                                }
                            }
                            actions.push(YouTubeAction::Status(msg, false));
                        }
                        Err(e) => {
                            match target {
                                UploadTarget::Main => {
                                    self.main_item_state = ItemUploadState::Failed(e.clone());
                                    self.upload_error = Some(e.clone());
                                }
                                UploadTarget::Short => {
                                    self.short_item_state = ItemUploadState::Failed(e.clone());
                                }
                            }
                            actions.push(YouTubeAction::Status(format!("{label}: {e}"), true));
                        }
                    }
                }
                YtEvent::BatchDone => {
                    self.uploading = false;
                    self.active_upload_target = None;
                }
            }
        }
        actions
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        config: &mut AppConfig,
        compiled_videos: &[CompiledVideoEntry],
        saved_thumbs: &[SavedThumbEntry],
    ) -> Vec<YouTubeAction> {
        let mut actions = self.poll(config);

        let scroll_out = egui::ScrollArea::vertical()
            .id_salt("youtube_upload_scroll")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Header row
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("YouTube Studio Upload")
                            .size(18.0)
                            .strong()
                            .color(ACCENT),
                    );
                    if !config.youtube_refresh_token.trim().is_empty() {
                        let ch = if config.youtube_channel_name.trim().is_empty() {
                            "YouTube Channel"
                        } else {
                            config.youtube_channel_name.trim()
                        };
                        pill(ui, &format!("Connected: {ch}"), COLOR_OK);
                    } else {
                        pill(ui, "Fast Path Ready (No API Needed)", COLOR_INFO);
                    }
                });
                ui.label(
                    RichText::new(
                        "Upload directly to YouTube Studio via Google OAuth, or use the zero-setup Fast Path to copy formatted metadata and open YouTube Studio immediately.",
                    )
                    .size(12.0)
                    .color(TEXT_MUTED),
                );
                ui.add_space(8.0);

                // Success banner
                if let Some(success) = self.last_success.clone() {
                    banner_frame(COLOR_OK).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            pill(ui, "UPLOADED", COLOR_OK);
                            ui.label(
                                RichText::new(format!("Video ID: {}", success.video_id))
                                    .strong()
                                    .color(TEXT_MAIN),
                            );
                            if success.thumbnail_uploaded {
                                pill(ui, "Thumbnail Set", COLOR_OK);
                            }
                            if ui.button("Open in YouTube Studio").clicked() {
                                open_url_in_browser(&success.studio_url);
                            }
                            if ui.button("Open Video Link").clicked() {
                                open_url_in_browser(&success.watch_url);
                            }
                            if ui.button("Copy Link").clicked() {
                                ctx.copy_text(success.watch_url.clone());
                                actions.push(YouTubeAction::Status(
                                    "Copied YouTube video link to clipboard.".to_string(),
                                    false,
                                ));
                            }
                            if ui.small_button("Dismiss").clicked() {
                                self.last_success = None;
                            }
                        });
                        if let Some(warn) = &success.thumbnail_warning {
                            ui.label(
                                RichText::new(format!("Thumbnail note: {warn}"))
                                    .size(11.5)
                                    .color(COLOR_WARN),
                            );
                        }
                        ui.label(
                            RichText::new(
                                "Note: Unverified personal Google Cloud OAuth apps upload videos as Private drafts until you publish or flip visibility in YouTube Studio.",
                            )
                            .size(11.5)
                            .color(TEXT_MUTED),
                        );
                    });
                    ui.add_space(8.0);
                }

                // Error banner
                if let Some(err) = self.upload_error.clone() {
                    banner_frame(COLOR_ERR).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            pill(ui, "UPLOAD ERROR", COLOR_ERR);
                            ui.label(RichText::new(&err).color(COLOR_ERR));
                            if ui.small_button("Dismiss").clicked() {
                                self.upload_error = None;
                            }
                        });
                    });
                    ui.add_space(8.0);
                }

                // Step 1: Select Video & Thumbnail
                card_frame().show(ui, |ui| {
                    step_header(
                        ui,
                        1,
                        "Select Video & Thumbnail",
                        "Pick a compiled video or Short, plus an optional custom thumbnail",
                    );
                    ui.add_space(6.0);

                    // Video selector
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Video:").strong());
                        let selected_label = self
                            .video_path
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|s| s.to_str())
                            .unwrap_or("Select a compiled video...");
                        let mut picked_video: Option<PathBuf> = None;
                        egui::ComboBox::from_id_salt("yt_video_combo")
                            .selected_text(selected_label)
                            .width(340.0)
                            .show_ui(ui, |ui| {
                                if compiled_videos.is_empty() {
                                    ui.label(
                                        RichText::new("No compiled videos found yet — use Browse Any Video...")
                                            .color(TEXT_MUTED),
                                    );
                                }
                                for v in compiled_videos {
                                    let dur = v.duration.map(fmt_dur).unwrap_or_else(|| "?".to_string());
                                    let label = format!("{} ({}, {})", v.name, dur, human_size(v.size));
                                    if ui
                                        .selectable_label(
                                            self.video_path.as_ref() == Some(&v.path),
                                            label,
                                        )
                                        .clicked()
                                    {
                                        picked_video = Some(v.path.clone());
                                    }
                                }
                            });
                        if let Some(p) = picked_video {
                            self.load_video(p, false, None, None, None);
                        }

                        if ui.button("Browse Any Video...").clicked() && !cfg!(test) {
                            if let Some(p) = rfd::FileDialog::new()
                                .set_title("Select Video to Upload")
                                .add_filter("Video files", &["mp4", "mkv", "mov", "webm", "avi"])
                                .pick_file()
                            {
                                self.load_video(p, false, None, None, None);
                            }
                        }

                        if let Some(ref vp) = self.video_path {
                            if ui.button("Show in Explorer").clicked() {
                                reveal_file_in_explorer(vp);
                            }
                        }
                    });

                    if let Some(ref vp) = self.video_path {
                        let size_txt = std::fs::metadata(vp)
                            .map(|m| human_size(m.len()))
                            .unwrap_or_else(|_| "missing".to_string());
                        ui.label(
                            RichText::new(format!("File: {}  ({size_txt})", vp.display()))
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    }

                    ui.add_space(4.0);

                    // Thumbnail selector
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Thumbnail:").strong());
                        let thumb_label = self
                            .thumbnail_path
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|s| s.to_str())
                            .unwrap_or("None (use YouTube auto-generated)");
                        egui::ComboBox::from_id_salt("yt_thumb_combo")
                            .selected_text(thumb_label)
                            .width(340.0)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(self.thumbnail_path.is_none(), "None")
                                    .clicked()
                                {
                                    self.thumbnail_path = None;
                                }
                                for t in saved_thumbs {
                                    let label = format!("{} ({})", t.name, human_size(t.size));
                                    if ui
                                        .selectable_label(
                                            self.thumbnail_path.as_ref() == Some(&t.path),
                                            label,
                                        )
                                        .clicked()
                                    {
                                        self.thumbnail_path = Some(t.path.clone());
                                    }
                                }
                            });
                        if ui.button("Browse Thumbnail...").clicked() && !cfg!(test) {
                            if let Some(p) = rfd::FileDialog::new()
                                .set_title("Select Thumbnail Image")
                                .add_filter("Images", &["jpg", "jpeg", "png"])
                                .pick_file()
                            {
                                self.thumbnail_path = Some(p);
                            }
                        }
                        if self.thumbnail_path.is_some() && ui.small_button("Clear").clicked() {
                            self.thumbnail_path = None;
                        }
                    });
                });

                ui.add_space(8.0);

                // Step 2: Metadata (Title, Description, Music Credit, Tags, Category, Privacy)
                card_frame().show(ui, |ui| {
                    step_header(
                        ui,
                        2,
                        "Video Details & Metadata",
                        "Edit title, description, tags, and visibility — works for both Fast Path & API upload",
                    );
                    ui.add_space(6.0);

                    // Category, Visibility & Game Selector (top of Step 2 so Game informs Title & Tags)
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Category:").strong());
                        let cat_label = YOUTUBE_CATEGORIES
                            .iter()
                            .find(|(id, _)| *id == config.youtube_default_category)
                            .map(|(_, l)| *l)
                            .unwrap_or("Gaming");
                        let mut cfg_changed = false;
                        egui::ComboBox::from_id_salt("yt_category_combo")
                            .selected_text(cat_label)
                            .width(165.0)
                            .show_ui(ui, |ui| {
                                for (id, label) in YOUTUBE_CATEGORIES {
                                    if ui
                                        .selectable_value(
                                            &mut config.youtube_default_category,
                                            (*id).to_string(),
                                            *label,
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                }
                            });

                        ui.add_space(10.0);
                        ui.label(RichText::new("Visibility:").strong());
                        let priv_label = YOUTUBE_PRIVACIES
                            .iter()
                            .find(|(id, _)| *id == config.youtube_default_privacy)
                            .map(|(_, l)| *l)
                            .unwrap_or("Private");
                        egui::ComboBox::from_id_salt("yt_privacy_combo")
                            .selected_text(priv_label)
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                for (id, label) in YOUTUBE_PRIVACIES {
                                    if ui
                                        .selectable_value(
                                            &mut config.youtube_default_privacy,
                                            (*id).to_string(),
                                            *label,
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                }
                            });
                        if cfg_changed {
                            config.save();
                            actions.push(YouTubeAction::ConfigChanged);
                        }
                    });

                    // Game Selector whenever Category is Gaming ("20")
                    if config.youtube_default_category == "20" {
                        ui.add_space(6.0);
                        let mut game_changed = false;
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Game:").strong().color(ACCENT));
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut config.youtube_game)
                                        .desired_width(240.0)
                                        .hint_text("Type any game title..."),
                                )
                                .changed()
                            {
                                game_changed = true;
                            }
                            if !config.youtube_game.trim().is_empty() && ui.small_button("Clear").clicked() {
                                config.youtube_game.clear();
                                game_changed = true;
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Quick pick:").size(11.0).color(TEXT_MUTED));
                            for preset in POPULAR_GAME_PRESETS {
                                let selected = config.youtube_game.eq_ignore_ascii_case(preset);
                                if ui.selectable_label(selected, RichText::new(*preset).size(11.0)).clicked() {
                                    config.youtube_game = (*preset).to_string();
                                    game_changed = true;
                                }
                            }
                        });
                        ui.label(
                            RichText::new("Note: YouTube's public API doesn't expose Studio's game-entity picker directly — ClipFarm uses this game name to craft your titles, descriptions, hashtags, and SEO tags.")
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                        if game_changed {
                            config.save();
                            actions.push(YouTubeAction::ConfigChanged);
                        }
                    }

                    ui.add_space(8.0);

                    // One-click Game-Aware Title & SEO Tag Generator
                    ui.horizontal_wrapped(|ui| {
                        let gen_btn = egui::Button::new(
                            RichText::new(if self.seo_busy {
                                "Generating Titles & Tags..."
                            } else {
                                "Generate Titles & Tags"
                            })
                            .strong()
                            .color(Color32::BLACK),
                        )
                        .fill(COLOR_AI)
                        .corner_radius(egui::CornerRadius::same(6));
                        if ui.add_enabled(!self.seo_busy, gen_btn).clicked() {
                            self.seo_busy = true;
                            self.seo_note.clear();
                            let ollama_url = config.ollama_url.clone();
                            let model = config.ollama_model.clone();
                            let ai_enabled = config.ai_enabled && !cfg!(test);
                            let game = config.youtube_game.clone();
                            let fname = self
                                .video_path
                                .as_ref()
                                .and_then(|p| p.file_name())
                                .and_then(|s| s.to_str())
                                .unwrap_or("")
                                .to_string();
                            let is_short = self.is_short;
                            let vibe = config.ai_vibe_hint.clone();
                            let res_hint = match config.output_preset {
                                crate::config::OutputPreset::YouTube4K => "4K".to_string(),
                                crate::config::OutputPreset::YouTube1080p => "1080p".to_string(),
                                crate::config::OutputPreset::Original => String::new(),
                            };
                            let tx = self.tx.clone();
                            std::thread::spawn(move || {
                                let seo = generate_seo_with_fallback(
                                    &ollama_url,
                                    &model,
                                    ai_enabled,
                                    &game,
                                    &fname,
                                    is_short,
                                    &vibe,
                                    &res_hint,
                                );
                                let _ = tx.send(YtEvent::SeoFinished(seo));
                            });
                        }
                        if !self.seo_note.is_empty() && !self.seo_busy {
                            ui.label(RichText::new(&self.seo_note).size(11.5).color(COLOR_OK));
                        } else if !self.seo_busy {
                            ui.label(
                                RichText::new("Creates 4 click-worthy titles + game-aware 500-char SEO tags (uses local Ollama when on, smart generator otherwise)")
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        }
                    });
                    if self.seo_busy {
                        ui.add_space(4.0);
                        studio_progress_bar(
                            ui,
                            "yt_seo_gen",
                            None,
                            "Generating game-aware titles & SEO tags...",
                            if config.ai_enabled { "Ollama AI" } else { "Smart SEO" },
                        );
                    }

                    ui.add_space(6.0);

                    // Title row
                    let title_len = self.title.chars().count();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Title").strong());
                        ui.label(
                            RichText::new(format!("{title_len}/{YOUTUBE_TITLE_MAX_CHARS}"))
                                .size(11.5)
                                .color(if title_len > YOUTUBE_TITLE_MAX_CHARS {
                                    COLOR_ERR
                                } else {
                                    TEXT_MUTED
                                }),
                        );
                        ui.checkbox(&mut self.is_short, "YouTube Short (#Shorts)");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Copy Title").clicked() {
                                ctx.copy_text(self.title.clone());
                                actions.push(YouTubeAction::Status(
                                    "Copied title to clipboard.".to_string(),
                                    false,
                                ));
                            }
                        });
                    });
                    if self.pending_sync_title.is_some()
                        || self.pending_sync_tags.is_some()
                        || self.pending_sync_description.is_some()
                    {
                        banner_frame(COLOR_INFO).show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                pill(ui, "Sync", COLOR_INFO);
                                ui.label(
                                    RichText::new("Newer title/tags from Thumbnail Maker available (your manual edits were kept).")
                                        .size(11.5)
                                        .color(TEXT_MAIN),
                                );
                                if ui.small_button("Apply to Upload").clicked() {
                                    if let Some(t) = self.pending_sync_title.take() {
                                        self.title = t;
                                    }
                                    if let Some(tg) = self.pending_sync_tags.take() {
                                        self.tags_csv = tg;
                                    }
                                    if let Some(d) = self.pending_sync_description.take() {
                                        self.description = d;
                                    }
                                }
                                if ui.small_button("Dismiss").clicked() {
                                    self.pending_sync_title = None;
                                    self.pending_sync_tags = None;
                                    self.pending_sync_description = None;
                                }
                            });
                        });
                        ui.add_space(4.0);
                    }
                    if ui.add(
                        egui::TextEdit::singleline(&mut self.title)
                            .desired_width(f32::INFINITY)
                            .hint_text("Enter your YouTube video title..."),
                    ).changed() {
                        self.user_edited_title = true;
                    }

                    if !self.suggested_titles.is_empty() {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Title picks (click to use):")
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                        ui.horizontal_wrapped(|ui| {
                            for pick in &self.suggested_titles {
                                let active = self.title == *pick;
                                let btn = egui::Button::new(
                                    RichText::new(pick)
                                        .size(11.5)
                                        .color(if active { Color32::BLACK } else { TEXT_MAIN }),
                                )
                                .fill(if active { ACCENT } else { crate::theme::CARD_BG_ALT })
                                .corner_radius(egui::CornerRadius::same(6));
                                if ui.add(btn).clicked() {
                                    self.title = pick.clone();
                                }
                            }
                        });
                    }

                    ui.add_space(6.0);

                    // Description row
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Description").strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Copy Description").clicked() {
                                let merged_desc = self.effective_description();
                                let full_desc = format_description(
                                    &merged_desc,
                                    &self.music_credit,
                                    self.is_short,
                                    &self.title,
                                );
                                ctx.copy_text(full_desc);
                                actions.push(YouTubeAction::Status(
                                    "Copied formatted description to clipboard.".to_string(),
                                    false,
                                ));
                            }
                        });
                    });
                    if ui.add(
                        egui::TextEdit::multiline(&mut self.description)
                            .desired_width(f32::INFINITY)
                            .desired_rows(4)
                            .hint_text("Write your video description... (music credit & #Shorts are appended automatically)"),
                    ).changed() {
                        self.user_edited_description = true;
                    }

                    if !self.is_short {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.checkbox(
                                &mut self.include_chapters,
                                RichText::new("Include Chapters in Description").strong(),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if !self.chapters.trim().is_empty()
                                    && ui.small_button("Copy Chapters").clicked()
                                {
                                    ctx.copy_text(self.chapters.clone());
                                    actions.push(YouTubeAction::Status(
                                        "Copied chapters to clipboard.".to_string(),
                                        false,
                                    ));
                                }
                            });
                        });
                        if self.include_chapters || !self.chapters.trim().is_empty() {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.chapters)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(3)
                                    .hint_text("0:00 Clip 1\n0:14 Clip 2 (auto-filled from Clip Stitcher or .chapters.txt)"),
                            );
                            if crate::chapters::chapters_text_has_short_gap(&self.chapters) {
                                ui.label(
                                    RichText::new(
                                        "Clips under 10s won't show YouTube scrub-bar chapters, but every timestamp in the description is still clickable.",
                                    )
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                                );
                            }
                        }
                    }

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Music Credit (auto-appended):").size(12.0).color(TEXT_MUTED));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.music_credit)
                                .desired_width(f32::INFINITY)
                                .hint_text("Optional attribution line from Music Library"),
                        );
                    });

                    ui.add_space(6.0);

                    // Tags row with live 500-char counter
                    let raw_tag_chars = raw_tags_char_count(&self.tags_csv, self.is_short);
                    let tag_color = if raw_tag_chars > YOUTUBE_TAGS_MAX_CHARS {
                        COLOR_ERR
                    } else if raw_tag_chars > 420 {
                        COLOR_WARN
                    } else {
                        TEXT_MUTED
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Tags (comma-separated)").strong());
                        ui.label(
                            RichText::new(format!("{raw_tag_chars}/{YOUTUBE_TAGS_MAX_CHARS} chars"))
                                .size(11.5)
                                .color(tag_color),
                        );
                        if raw_tag_chars > YOUTUBE_TAGS_MAX_CHARS {
                            ui.label(
                                RichText::new("(extra tags auto-trimmed to 500 on upload)")
                                    .size(11.0)
                                    .color(COLOR_WARN),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Copy Tags").clicked() {
                                let (tags, _) = parse_and_clamp_tags(&self.tags_csv, self.is_short);
                                ctx.copy_text(tags.join(", "));
                                actions.push(YouTubeAction::Status(
                                    "Copied tags to clipboard.".to_string(),
                                    false,
                                ));
                            }
                            if ui
                                .add(secondary_button("Suggest Tags"))
                                .on_hover_text("Generate game-aware YouTube tags (automatically kept within 500 chars)")
                                .clicked()
                            {
                                let fname = self
                                    .video_path
                                    .as_ref()
                                    .and_then(|p| p.file_name())
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("video.mp4");
                                let seo = generate_offline_seo(
                                    &config.youtube_game,
                                    fname,
                                    self.is_short,
                                    &config.ai_vibe_hint,
                                    if self.is_short { "Shorts" } else { "1080p" },
                                );
                                if !seo.tags_csv.trim().is_empty() {
                                    self.tags_csv = seo.tags_csv;
                                    self.user_edited_tags = false;
                                    actions.push(YouTubeAction::Status(
                                        "Suggested game-aware tags (<= 500 chars).".to_string(),
                                        false,
                                    ));
                                }
                            }
                        });
                    });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.tags_csv)
                            .desired_width(f32::INFINITY)
                            .hint_text("e.g. gaming, pvp, highlights, montage"),
                    );

                    ui.add_space(6.0);

                });

                ui.add_space(8.0);

                // Scheduled Publish (Local Time)
                card_frame().show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut self.schedule_enabled,
                            RichText::new("Schedule publish date & time (local time)").strong(),
                        );
                        if self.schedule_enabled {
                            pill(ui, "Sets visibility to Private until publish time", COLOR_INFO);
                        }
                    });
                    if self.schedule_enabled {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Date (YYYY-MM-DD):");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.schedule_date)
                                    .desired_width(110.0)
                                    .hint_text("2026-12-30"),
                            );
                            ui.label("Time (24h HH:MM):");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.schedule_time)
                                    .desired_width(72.0)
                                    .hint_text("18:00"),
                            );
                        });
                        match self.main_publish_at() {
                            Ok(Some(utc)) => {
                                ui.label(
                                    RichText::new(format!("Scheduled UTC: {utc} (privacyStatus: private)"))
                                        .size(11.0)
                                        .color(COLOR_OK),
                                );
                            }
                            Err(msg) => {
                                ui.label(RichText::new(msg).size(11.5).color(COLOR_ERR));
                            }
                            Ok(None) => {}
                        }
                    }
                });

                // Paired Companion Short card (when a .pair.json sidecar or paired render is loaded)
                if let Some(short_path) = self.short_video_path.clone() {
                    ui.add_space(8.0);
                    elevated_card_frame().show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            pill(ui, "PAIRED SHORT (9:16)", COLOR_AI);
                            ui.checkbox(
                                &mut self.short_include_in_upload,
                                RichText::new("Upload Companion Short together").strong(),
                            );
                            let short_name = short_path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("short.mp4");
                            ui.label(RichText::new(short_name).size(11.5).color(TEXT_MUTED));
                            if ui.small_button("Unlink").clicked() {
                                self.short_video_path = None;
                                self.short_thumbnail_path = None;
                                self.short_item_state = ItemUploadState::Idle;
                            }
                        });

                        if self.short_include_in_upload {
                            ui.add_space(4.0);
                            // Companion Short thumbnail row
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("Short Thumbnail:").size(12.0).strong());
                                if let Some(ref st) = self.short_thumbnail_path {
                                    let tname = st.file_name().and_then(|s| s.to_str()).unwrap_or("thumb.jpg");
                                    pill(ui, tname, COLOR_OK);
                                } else {
                                    ui.label(RichText::new("None (auto-attaches if saved)").size(11.5).color(TEXT_MUTED));
                                }
                                if ui.small_button("Browse Short Thumb...").clicked() && !cfg!(test) {
                                    if let Some(p) = rfd::FileDialog::new()
                                        .set_title("Select Companion Short Thumbnail")
                                        .add_filter("Images", &["jpg", "jpeg", "png"])
                                        .pick_file()
                                    {
                                        self.short_thumbnail_path = Some(p);
                                    }
                                }
                            });

                            ui.add_space(4.0);
                            ui.checkbox(
                                &mut self.short_inherit_metadata,
                                "Inherit title, description, tags, and visibility from Main Video",
                            );
                            if !self.short_inherit_metadata {
                                ui.horizontal(|ui| {
                                    ui.label("Short Title:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.short_title)
                                            .desired_width(f32::INFINITY)
                                            .hint_text("Leave blank to inherit main title"),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Short Desc:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.short_description)
                                            .desired_width(f32::INFINITY)
                                            .hint_text("Leave blank to inherit main description"),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Short Tags:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.short_tags_csv)
                                            .desired_width(f32::INFINITY)
                                            .hint_text("Leave blank to inherit main tags"),
                                    );
                                });
                            }

                            // Companion Short scheduling
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(
                                    &mut self.short_schedule_enabled,
                                    "Schedule Companion Short separately",
                                );
                                if self.short_schedule_enabled && self.schedule_enabled {
                                    ui.checkbox(
                                        &mut self.short_schedule_plus_one_day,
                                        "Publish 1 day after Main Video",
                                    );
                                }
                            });
                            if self.short_schedule_enabled
                                && !(self.short_schedule_plus_one_day && self.schedule_enabled)
                            {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("Short Date:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.short_schedule_date)
                                            .desired_width(110.0),
                                    );
                                    ui.label("Short Time:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.short_schedule_time)
                                            .desired_width(72.0),
                                    );
                                });
                            }
                            if self.short_schedule_enabled {
                                match self.short_publish_at() {
                                    Ok(Some(utc)) => {
                                        ui.label(
                                            RichText::new(format!("Short Scheduled UTC: {utc}"))
                                                .size(11.0)
                                                .color(COLOR_OK),
                                        );
                                    }
                                    Err(msg) => {
                                        ui.label(RichText::new(msg).size(11.5).color(COLOR_ERR));
                                    }
                                    Ok(None) => {}
                                }
                            }

                            // Per-item results for Paired Upload
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                match &self.main_item_state {
                                    ItemUploadState::Succeeded(ok) => {
                                        pill(ui, &format!("Main Uploaded: {}", ok.video_id), COLOR_OK);
                                        if ui.small_button("Open Main").clicked() {
                                            open_url_in_browser(&ok.studio_url);
                                        }
                                    }
                                    ItemUploadState::Failed(err) => {
                                        pill(ui, "Main Failed", COLOR_ERR);
                                        ui.label(RichText::new(err).size(11.0).color(COLOR_ERR));
                                    }
                                    ItemUploadState::Uploading => {
                                        pill(ui, "Main Uploading...", COLOR_WARN);
                                    }
                                    ItemUploadState::Idle => {}
                                }
                                match &self.short_item_state {
                                    ItemUploadState::Succeeded(ok) => {
                                        pill(ui, &format!("Short Uploaded: {}", ok.video_id), COLOR_OK);
                                        if ui.small_button("Open Short").clicked() {
                                            open_url_in_browser(&ok.studio_url);
                                        }
                                    }
                                    ItemUploadState::Failed(err) => {
                                        pill(ui, "Short Failed", COLOR_ERR);
                                        ui.label(RichText::new(err).size(11.0).color(COLOR_ERR));
                                    }
                                    ItemUploadState::Uploading => {
                                        pill(ui, "Short Uploading...", COLOR_WARN);
                                    }
                                    ItemUploadState::Idle => {}
                                }
                            });
                        }
                    });
                }

                ui.add_space(8.0);

                // Step 3A: Zero-Setup Fast Path
                card_frame().show(ui, |ui| {
                    step_header(
                        ui,
                        3,
                        "Fast Path — Copy & Open YouTube Studio",
                        "Works right now with zero API keys or Google Cloud setup",
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let fast_btn = egui::Button::new(
                            RichText::new("Copy Metadata & Open YouTube Studio")
                                .size(13.5)
                                .strong()
                                .color(TEXT_MAIN),
                        )
                        .min_size(egui::Vec2::new(260.0, 34.0));
                        if ui.add(fast_btn).clicked() {
                            let meta = self.current_metadata(config);
                            let bundle = format_clipboard_bundle(&meta);
                            ctx.copy_text(bundle);
                            open_url_in_browser(YOUTUBE_STUDIO_UPLOAD_URL);
                            if let Some(ref vp) = self.video_path {
                                reveal_file_in_explorer(vp);
                            }
                            actions.push(YouTubeAction::Status(
                                "Copied Title/Description/Tags, opened YouTube Studio, and highlighted video in Explorer.".to_string(),
                                false,
                            ));
                        }
                        if ui.button("Copy All Metadata Only").clicked() {
                            let meta = self.current_metadata(config);
                            ctx.copy_text(format_clipboard_bundle(&meta));
                            actions.push(YouTubeAction::Status(
                                "Copied formatted metadata bundle to clipboard.".to_string(),
                                false,
                            ));
                        }
                    });
                });

                ui.add_space(8.0);

                // Step 3B: Direct YouTube Data API v3 Upload
                card_frame().show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        step_header(
                            ui,
                            4,
                            "Direct YouTube API Upload",
                            "1-click resumable upload with custom thumbnail via your own free Google OAuth credentials",
                        );
                    });
                    ui.add_space(6.0);

                    // Collapsible 3-minute setup guide
                    ui.horizontal(|ui| {
                        let guide_label = if self.show_setup_guide {
                            "v Hide 3-Minute Google Cloud Setup Guide"
                        } else {
                            "> Show 3-Minute Google Cloud Setup Guide"
                        };
                        if ui.button(guide_label).clicked() {
                            self.show_setup_guide = !self.show_setup_guide;
                        }
                        if ui.button("Open Google Cloud Console").clicked() {
                            open_url_in_browser(GOOGLE_CLOUD_YOUTUBE_API_URL);
                        }
                    });

                    if self.show_setup_guide {
                        ui.add_space(4.0);
                        banner_frame(COLOR_INFO).show(ui, |ui| {
                            ui.label(RichText::new("One-Time Free Google Cloud Setup (~3 minutes):").strong().color(COLOR_INFO));
                            ui.label("1. Click 'Open Google Cloud Console' above, create or pick a project, and enable 'YouTube Data API v3'.");
                            ui.label("2. Go to APIs & Services -> OAuth consent screen -> External -> fill App Name ('ClipFarm') & your email.");
                            ui.label("3. Under Test Users, add your own Google/YouTube email address (required while app is in Testing mode).");
                            ui.label("4. Go to Credentials -> Create Credentials -> OAuth client ID -> Application type: 'Desktop app'.");
                            ui.label("5. Paste the Client ID and Client Secret below, then click 'Sign in with Google'.");
                            ui.label(
                                RichText::new("Note: Personal unverified Google Cloud apps upload videos as Private drafts until you publish them in YouTube Studio.")
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        });
                    }

                    ui.add_space(6.0);

                    // OAuth credentials (ALWAYS masked — safe on stream/screenshots; never revealable)
                    let mut creds_changed = false;
                    let has_cid = !config.youtube_client_id.trim().is_empty();
                    let has_csec = !config.youtube_client_secret.trim().is_empty();
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Client ID:").size(12.0));
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut config.youtube_client_id)
                                    .password(true)
                                    .desired_width(300.0)
                                    .hint_text("Paste Google OAuth Client ID (masked)"),
                            )
                            .changed()
                        {
                            creds_changed = true;
                        }
                        if has_cid {
                            pill(ui, "Saved", COLOR_OK);
                            if ui.small_button("Clear").clicked() {
                                config.youtube_client_id.clear();
                                creds_changed = true;
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Client Secret:").size(12.0));
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut config.youtube_client_secret)
                                    .password(true)
                                    .desired_width(280.0)
                                    .hint_text("Paste Google OAuth Client Secret (masked)"),
                            )
                            .changed()
                        {
                            creds_changed = true;
                        }
                        if has_csec {
                            pill(ui, "Saved", COLOR_OK);
                            if ui.small_button("Clear").clicked() {
                                config.youtube_client_secret.clear();
                                creds_changed = true;
                            }
                        }
                    });
                    ui.label(
                        RichText::new("Credentials are always masked on screen and stored only in your local config.")
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                    if creds_changed {
                        config.save();
                        actions.push(YouTubeAction::ConfigChanged);
                    }

                    ui.add_space(6.0);

                    let connected = !config.youtube_refresh_token.trim().is_empty();
                    ui.horizontal_wrapped(|ui| {
                        if connected {
                            let ch = if config.youtube_channel_name.trim().is_empty() {
                                "YouTube Channel"
                            } else {
                                config.youtube_channel_name.trim()
                            };
                            pill(ui, &format!("Connected: {ch}"), COLOR_OK);
                            if ui
                                .add_enabled(!self.uploading, egui::Button::new("Sign Out"))
                                .clicked()
                            {
                                config.youtube_refresh_token.clear();
                                config.youtube_channel_name.clear();
                                config.save();
                                actions.push(YouTubeAction::ConfigChanged);
                                actions.push(YouTubeAction::Status(
                                    "Signed out of YouTube.".to_string(),
                                    false,
                                ));
                            }
                        } else if self.signing_in {
                            pill(ui, "Waiting for Google sign-in in browser...", COLOR_WARN);
                            if ui.button("Cancel Sign-In").clicked() {
                                self.oauth_cancel.store(true, Ordering::Relaxed);
                            }
                        } else {
                            let can_sign_in = !config.youtube_client_id.trim().is_empty()
                                && !config.youtube_client_secret.trim().is_empty();
                            if ui
                                .add_enabled(
                                    can_sign_in,
                                    egui::Button::new(
                                        RichText::new("Sign in with Google").strong(),
                                    ),
                                )
                                .on_disabled_hover_text("Paste your Google OAuth Client ID and Client Secret first")
                                .clicked()
                            {
                                self.signing_in = true;
                                self.auth_error = None;
                                self.oauth_cancel = Arc::new(AtomicBool::new(false));
                                let cancel = self.oauth_cancel.clone();
                                let cid = config.youtube_client_id.clone();
                                let csec = config.youtube_client_secret.clone();
                                let tx = self.tx.clone();
                                std::thread::spawn(move || {
                                    let res = run_oauth_sign_in(&cid, &csec, cancel);
                                    let _ = tx.send(YtEvent::OAuthFinished(res));
                                });
                            }
                        }
                    });

                    if let Some(ref err) = self.auth_error {
                        ui.label(RichText::new(err).size(12.0).color(COLOR_ERR));
                    }

                    ui.add_space(10.0);

                    // Upload CTA & progress
                    if self.uploading {
                        let frac = self.upload_fraction.clamp(0.0, 1.0);
                        let pct = (frac * 100.0).round() as u32;
                        let speed_mb = self.upload_speed_bps / (1024.0 * 1024.0);
                        let eta_str = self
                            .upload_eta_secs
                            .map(format_eta)
                            .filter(|s| !s.is_empty());
                        let detail_right = if self.upload_total_bytes > 0 {
                            let mut parts = vec![
                                format!("{pct}%"),
                                format!(
                                    "{} / {}",
                                    human_size(self.upload_bytes_sent),
                                    human_size(self.upload_total_bytes)
                                ),
                            ];
                            if speed_mb >= 0.05 {
                                parts.push(format!("{speed_mb:.1} MB/s"));
                            }
                            if let Some(eta) = eta_str {
                                parts.push(format!("ETA {eta}"));
                            }
                            parts.join(" · ")
                        } else {
                            format!("{pct}%")
                        };
                        studio_progress_bar(
                            ui,
                            "yt_upload_progress",
                            Some(frac),
                            &self.upload_stage,
                            &detail_right,
                        );
                        ui.add_space(6.0);
                        if ui.button("Cancel Upload").clicked() {
                            self.upload_cancel.store(true, Ordering::Relaxed);
                            self.upload_stage = "Cancelling upload...".to_string();
                        }
                    } else {
                        let has_paired_short = self.short_include_in_upload
                            && self.short_video_path.as_ref().map(|p| p.is_file()).unwrap_or(false);
                        let main_sched_ok = self.main_publish_at().is_ok();
                        let short_sched_ok = !has_paired_short || self.short_publish_at().is_ok();
                        let sched_ok = main_sched_ok && short_sched_ok;
                        let can_upload = connected
                            && self.video_path.as_ref().map(|p| p.is_file()).unwrap_or(false)
                            && !self.signing_in
                            && sched_ok;

                        let main_failed = matches!(self.main_item_state, ItemUploadState::Failed(_));
                        let short_failed = has_paired_short && matches!(self.short_item_state, ItemUploadState::Failed(_));
                        let any_succeeded = matches!(self.main_item_state, ItemUploadState::Succeeded(_))
                            || matches!(self.short_item_state, ItemUploadState::Succeeded(_));

                        let cta_label = if has_paired_short {
                            "Upload Both (Main + Short)"
                        } else {
                            "Upload to YouTube"
                        };

                        ui.horizontal_wrapped(|ui| {
                            let resp = ui.add_enabled(can_upload, primary_cta(cta_label, 230.0));
                            if resp.clicked() {
                                self.last_success = None;
                                self.main_item_state = ItemUploadState::Idle;
                                self.short_item_state = ItemUploadState::Idle;
                                self.start_upload_items(config, true, has_paired_short);
                            }

                            if (main_failed || short_failed) && any_succeeded {
                                if ui
                                    .add_enabled(can_upload, secondary_button("Retry Failed Only"))
                                    .on_hover_text("Retries only the failed video without re-uploading the one that succeeded")
                                    .clicked()
                                {
                                    self.start_upload_items(config, main_failed, short_failed);
                                }
                            }

                            if !can_upload {
                                let hint = if !connected {
                                    "Sign in with Google above (or use the Fast Path button)"
                                } else if !sched_ok {
                                    "Fix scheduled publish date/time (must be in the future)"
                                } else {
                                    "Select a video file in Step 1 first"
                                };
                                ui.label(RichText::new(hint).size(12.0).color(TEXT_MUTED));
                            }
                        });
                    }
                });
            });

        draw_scroll_overflow_cue(ui, &scroll_out);

        actions
    }
}
