//! Smooth in-app playable video preview using off-thread FFmpeg decoding with hardware
//! acceleration (automatic software fallback), lower-resolution playback proxy scaling,
//! real frame pacing + late-frame dropping, non-blocking seeks, and synced ffplay audio.
use crate::config::TransitionPreset;
use crate::ffmpeg::{cmd_no_window, Tools, VideoInfo};
use crate::library::fmt_ts;
use crate::theme::{ACCENT, BG_OBSIDIAN, BORDER_SUBTLE, CARD_BG_ALT, TEXT_MAIN, TEXT_MUTED};
use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, RichText, Stroke, TextureHandle, TextureOptions, Vec2,
};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PREVIEW_FPS: u32 = 24;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PreviewFraming {
    /// Original aspect ratio scaled into <= 640x360 (still) or <= 480x270 (streaming proxy).
    Original,
    /// 9:16 vertical center-crop with horizontal pan (-1.0..=1.0).
    ShortsCenterCrop { pan: f32 },
    /// 9:16 vertical blurred background with centered source.
    ShortsBlurredBg,
}

impl PreviewFraming {
    pub fn key(self) -> (u8, i32) {
        match self {
            PreviewFraming::Original => (0, 0),
            PreviewFraming::ShortsCenterCrop { pan } => (1, (pan * 100.0).round() as i32),
            PreviewFraming::ShortsBlurredBg => (2, 0),
        }
    }
}

/// Compute even target dimensions for high-detail preview stills (<= 640x360 / 360x640).
pub fn preview_dimensions(src_w: u32, src_h: u32, framing: PreviewFraming) -> (u32, u32) {
    match framing {
        PreviewFraming::ShortsCenterCrop { .. } | PreviewFraming::ShortsBlurredBg => (360, 640),
        PreviewFraming::Original => {
            let sw = if src_w == 0 { 1280 } else { src_w } as f64;
            let sh = if src_h == 0 { 720 } else { src_h } as f64;
            let max_w = 640.0;
            let max_h = 360.0;
            let scale = (max_w / sw).min(max_h / sh).min(1.0);
            let mut w = (sw * scale).round() as u32;
            let mut h = (sh * scale).round() as u32;
            w = (w & !1).max(64);
            h = (h & !1).max(36);
            (w, h)
        }
    }
}

/// Compute lighter even proxy dimensions for smooth real-time playback (<= 480x270 / 270x480).
pub fn playback_proxy_dimensions(src_w: u32, src_h: u32, framing: PreviewFraming) -> (u32, u32) {
    match framing {
        PreviewFraming::ShortsCenterCrop { .. } | PreviewFraming::ShortsBlurredBg => (270, 480),
        PreviewFraming::Original => {
            let sw = if src_w == 0 { 1280 } else { src_w } as f64;
            let sh = if src_h == 0 { 720 } else { src_h } as f64;
            let max_w = 480.0;
            let max_h = 270.0;
            let scale = (max_w / sw).min(max_h / sh).min(1.0);
            let mut w = (sw * scale).round() as u32;
            let mut h = (sh * scale).round() as u32;
            w = (w & !1).max(64);
            h = (h & !1).max(36);
            (w, h)
        }
    }
}

/// Build the ffmpeg -vf string for the requested framing and target preview dimensions.
pub fn build_video_vf(
    src_w: u32,
    src_h: u32,
    tw: u32,
    th: u32,
    framing: PreviewFraming,
) -> String {
    match framing {
        PreviewFraming::Original => format!("scale={tw}:{th}:flags=fast_bilinear"),
        PreviewFraming::ShortsCenterCrop { pan } => {
            let sw = if src_w == 0 { 1920 } else { src_w };
            let sh = if src_h == 0 { 1080 } else { src_h };
            let target_ar = 9.0 / 16.0;
            let src_ar = sw as f64 / sh as f64;
            let (cw, ch) = if src_ar > target_ar {
                let ch = sh;
                let cw = ((sh as f64 * target_ar).round() as u32).min(sw);
                (cw.max(2) & !1, ch.max(2) & !1)
            } else {
                let cw = sw;
                let ch = ((sw as f64 / target_ar).round() as u32).min(sh);
                (cw.max(2) & !1, ch.max(2) & !1)
            };
            let max_x = sw.saturating_sub(cw);
            let p = ((pan.clamp(-1.0, 1.0) + 1.0) * 0.5) as f64;
            let x = ((max_x as f64) * p).round() as u32;
            let y = sh.saturating_sub(ch) / 2;
            format!("crop={cw}:{ch}:{x}:{y},scale={tw}:{th}:flags=fast_bilinear")
        }
        PreviewFraming::ShortsBlurredBg => {
            format!(
                "split[bg][fg];                 [bg]scale={tw}:{th}:force_original_aspect_ratio=increase,crop={tw}:{th},boxblur=16:2[b];                 [fg]scale={tw}:-2:force_original_aspect_ratio=decrease[f];                 [b][f]overlay=(W-w)/2:(H-h)/2"
            )
        }
    }
}

/// Build ffmpeg CLI args for streaming raw rgb24 frames (or a single frame when paused).
pub fn build_video_preview_args(
    source: &Path,
    start_secs: f64,
    tw: u32,
    th: u32,
    fps: u32,
    framing: PreviewFraming,
    src_w: u32,
    src_h: u32,
    single_frame: bool,
) -> Vec<String> {
    build_video_preview_args_ext(
        source,
        start_secs,
        tw,
        th,
        fps,
        framing,
        src_w,
        src_h,
        single_frame,
        false,
    )
}

/// Extended preview args builder supporting optional hardware decode (`-hwaccel auto`)
/// and low-latency streaming flags.
#[allow(clippy::too_many_arguments)]
pub fn build_video_preview_args_ext(
    source: &Path,
    start_secs: f64,
    tw: u32,
    th: u32,
    fps: u32,
    framing: PreviewFraming,
    src_w: u32,
    src_h: u32,
    single_frame: bool,
    use_hwaccel: bool,
) -> Vec<String> {
    let vf = build_video_vf(src_w, src_h, tw, th, framing);
    let mut args = Vec::with_capacity(28);
    if !single_frame {
        args.extend([
            "-fflags".to_string(),
            "nobuffer".to_string(),
            "-flags".to_string(),
            "low_delay".to_string(),
            "-threads".to_string(),
            "2".to_string(),
        ]);
    }
    if use_hwaccel {
        args.extend(["-hwaccel".to_string(), "auto".to_string()]);
    }
    args.extend([
        "-ss".to_string(),
        format!("{:.3}", start_secs.max(0.0)),
        "-i".to_string(),
        source.to_string_lossy().to_string(),
        "-an".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
        "-vf".to_string(),
        vf,
    ]);
    if single_frame {
        args.push("-frames:v".to_string());
        args.push("1".to_string());
    } else {
        args.push("-r".to_string());
        args.push(fps.max(1).to_string());
    }
    args.extend([
        "-pix_fmt".to_string(),
        "rgb24".to_string(),
        "-f".to_string(),
        "rawvideo".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "pipe:1".to_string(),
    ]);
    args
}

/// Build ffplay CLI args for synced audio playback with volume control.
pub fn build_audio_preview_args(source: &Path, start_secs: f64, volume: u8) -> Vec<String> {
    vec![
        "-nodisp".to_string(),
        "-vn".to_string(),
        "-autoexit".to_string(),
        "-loglevel".to_string(),
        "quiet".to_string(),
        "-volume".to_string(),
        volume.min(100).to_string(),
        "-ss".to_string(),
        format!("{:.3}", start_secs.max(0.0)),
        source.to_string_lossy().to_string(),
    ]
}

/// Render a fast ~1.3s MP4 transition preview showing the exact FFmpeg xfade effect
/// between two clips (or two crisp studio color cards if fewer than 2 clips are available).
pub fn render_transition_preview(
    ffmpeg: &Path,
    transition: TransitionPreset,
    transition_dur: f32,
    clip_a: Option<&Path>,
    clip_b: Option<&Path>,
) -> Result<PathBuf, String> {
    let out_path = std::env::temp_dir().join(format!(
        "clipfarm_tx_preview_{}.mp4",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&out_path);
    let d = (transition_dur as f64).clamp(0.15, 1.0);
    let seg_dur = (d + 0.55).max(0.85);
    let offset = (seg_dur - d).max(0.2);

    let mut cmd = cmd_no_window(ffmpeg);
    cmd.args(["-y", "-loglevel", "error"]);

    let fc = if let (Some(a), Some(b)) = (clip_a, clip_b) {
        cmd.args(["-t", &format!("{seg_dur:.3}"), "-i"]).arg(a);
        cmd.args(["-t", &format!("{seg_dur:.3}"), "-i"]).arg(b);
        let prep = format!(
            "[0:v]scale=480:270:force_original_aspect_ratio=decrease,pad=480:270:(ow-iw)/2:(oh-ih)/2:black,fps=24,format=yuv420p,setpts=PTS-STARTPTS[v0];             [1:v]scale=480:270:force_original_aspect_ratio=decrease,pad=480:270:(ow-iw)/2:(oh-ih)/2:black,fps=24,format=yuv420p,setpts=PTS-STARTPTS[v1];"
        );
        if let Some(xf) = transition.xfade_name() {
            format!("{prep}[v0][v1]xfade=transition={xf}:duration={d:.3}:offset={offset:.3}[vout]")
        } else {
            format!("{prep}[v0][v1]concat=n=2:v=1:a=0[vout]")
        }
    } else {
        // Synthetic two-card studio preview when < 2 clips are selected
        let prep = format!(
            "color=c=#1E3A5F:s=480x270:r=24:d={seg_dur:.3},format=yuv420p[v0];             color=c=#CC5500:s=480x270:r=24:d={seg_dur:.3},format=yuv420p[v1];"
        );
        if let Some(xf) = transition.xfade_name() {
            format!("{prep}[v0][v1]xfade=transition={xf}:duration={d:.3}:offset={offset:.3}[vout]")
        } else {
            format!("{prep}[v0][v1]concat=n=2:v=1:a=0[vout]")
        }
    };

    cmd.args([
        "-filter_complex",
        &fc,
        "-map",
        "[vout]",
        "-an",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-crf",
        "28",
        "-pix_fmt",
        "yuv420p",
    ])
    .arg(&out_path);

    let out = cmd
        .output()
        .map_err(|e| format!("Failed to run transition preview: {e}"))?;
    if !out.status.success() || !out_path.is_file() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Transition preview failed: {}", err.trim()));
    }
    Ok(out_path)
}

struct SharedFrame {
    image: Option<ColorImage>,
    timestamp: f64,
    generation: u64,
    eof: bool,
    error: Option<String>,
}

struct ActivePlayback {
    stop_flag: Arc<AtomicBool>,
    video_child: Arc<Mutex<Option<Child>>>,
    audio_child: Arc<Mutex<Option<Child>>>,
}

impl ActivePlayback {
    /// Non-blocking stop: signals the worker thread and reaps child processes off the UI thread
    /// so scrubbing and pausing never hitch the egui frame loop.
    fn kill_all_async(self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        let vc = self.video_child;
        let ac = self.audio_child;
        std::thread::spawn(move || {
            if let Ok(mut g) = vc.lock() {
                if let Some(mut c) = g.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
            if let Ok(mut g) = ac.lock() {
                if let Some(mut c) = g.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
        });
    }

    fn kill_audio_only_async(&self) {
        let ac = Arc::clone(&self.audio_child);
        std::thread::spawn(move || {
            if let Ok(mut g) = ac.lock() {
                if let Some(mut c) = g.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
        });
    }
}

pub struct PreviewUiResponse {
    pub position: f64,
    pub use_frame_clicked: bool,
    pub jumped: bool,
}

pub struct VideoPreviewPlayer {
    tex_id: &'static str,
    source: Option<PathBuf>,
    duration: f64,
    src_w: u32,
    src_h: u32,
    has_audio: bool,
    framing: PreviewFraming,
    position: f64,
    playing: bool,
    audio_enabled: bool,
    last_audio_vol: u8,
    last_audio_muted: bool,
    generation: u64,
    last_uploaded_gen: u64,
    texture: Option<TextureHandle>,
    shared: Arc<Mutex<SharedFrame>>,
    active: Option<ActivePlayback>,
    scrubbing: bool,
    last_scrub_req: Option<Instant>,
    error_msg: Option<String>,
}

impl VideoPreviewPlayer {
    pub fn new(tex_id: &'static str) -> Self {
        Self {
            tex_id,
            source: None,
            duration: 0.0,
            src_w: 1920,
            src_h: 1080,
            has_audio: true,
            framing: PreviewFraming::Original,
            position: 0.0,
            playing: false,
            audio_enabled: true,
            last_audio_vol: 45,
            last_audio_muted: false,
            generation: 0,
            last_uploaded_gen: 0,
            texture: None,
            shared: Arc::new(Mutex::new(SharedFrame {
                image: None,
                timestamp: 0.0,
                generation: 0,
                eof: false,
                error: None,
            })),
            active: None,
            scrubbing: false,
            last_scrub_req: None,
            error_msg: None,
        }
    }

    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn position(&self) -> f64 {
        self.position
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    pub fn stop(&mut self) {
        self.playing = false;
        if let Some(a) = self.active.take() {
            a.kill_all_async();
        }
    }

    pub fn clear(&mut self) {
        self.stop();
        self.source = None;
        self.duration = 0.0;
        self.position = 0.0;
        self.texture = None;
        self.error_msg = None;
    }

    /// Load a video source (does not auto-play unless play_immediately is true).
    pub fn load(
        &mut self,
        path: PathBuf,
        info: Option<&VideoInfo>,
        framing: PreviewFraming,
        tools: &Tools,
        volume: u8,
        muted: bool,
        play_immediately: bool,
    ) {
        let same_src = self.source.as_deref() == Some(path.as_path());
        self.stop();
        self.source = Some(path);
        if let Some(vi) = info {
            self.duration = vi.duration.max(0.1);
            self.src_w = vi.width;
            self.src_h = vi.height;
            self.has_audio = vi.has_audio;
        } else if !same_src {
            self.duration = 60.0;
            self.src_w = 1920;
            self.src_h = 1080;
            self.has_audio = true;
        }
        self.framing = framing;
        self.position = 0.0;
        self.error_msg = None;
        if play_immediately {
            self.start_playback(tools, volume, muted);
        } else {
            self.request_still_frame(tools);
        }
    }

    /// Update metadata once ffprobe completes for the currently loaded video.
    pub fn update_info(&mut self, info: &VideoInfo) {
        self.duration = info.duration.max(0.1);
        self.src_w = info.width;
        self.src_h = info.height;
        self.has_audio = info.has_audio;
        if self.position > self.duration {
            self.position = 0.0;
        }
    }

    /// Update framing (e.g. Shorts Center Crop <-> Blurred Bg or pan change).
    pub fn set_framing(&mut self, framing: PreviewFraming, tools: &Tools, volume: u8, muted: bool) {
        if self.framing.key() == framing.key() {
            return;
        }
        self.framing = framing;
        if self.source.is_none() {
            return;
        }
        if self.playing {
            self.start_playback(tools, volume, muted);
        } else {
            self.request_still_frame(tools);
        }
    }

    /// Jump to a timestamp and optionally start playing immediately.
    pub fn seek_to(
        &mut self,
        ts: f64,
        tools: &Tools,
        volume: u8,
        muted: bool,
        auto_play: bool,
    ) {
        self.position = ts.clamp(0.0, (self.duration - 0.05).max(0.0));
        if self.source.is_none() {
            return;
        }
        if auto_play || self.playing {
            self.start_playback(tools, volume, muted);
        } else {
            self.request_still_frame(tools);
        }
    }

    fn request_still_frame(&mut self, tools: &Tools) {
        let Some(src) = self.source.clone() else { return };
        let Some(ffmpeg) = tools.ffmpeg.clone() else {
            self.error_msg = Some("ffmpeg not found".into());
            return;
        };
        if let Some(a) = self.active.take() {
            a.kill_all_async();
        }
        self.generation = self.generation.wrapping_add(1);
        let gen = self.generation;
        let (tw, th) = preview_dimensions(self.src_w, self.src_h, self.framing);
        let args = build_video_preview_args(
            &src,
            self.position,
            tw,
            th,
            PREVIEW_FPS,
            self.framing,
            self.src_w,
            self.src_h,
            true,
        );
        let shared = Arc::clone(&self.shared);
        let ts = self.position;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let video_child = Arc::new(Mutex::new(None));
        let audio_child = Arc::new(Mutex::new(None));
        self.active = Some(ActivePlayback {
            stop_flag: Arc::clone(&stop_flag),
            video_child: Arc::clone(&video_child),
            audio_child,
        });

        std::thread::spawn(move || {
            let child = cmd_no_window(&ffmpeg)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let mut child = match child {
                Ok(c) => c,
                Err(e) => {
                    if let Ok(mut s) = shared.lock() {
                        s.error = Some(format!("Preview error: {e}"));
                    }
                    return;
                }
            };
            let mut stdout = match child.stdout.take() {
                Some(s) => s,
                None => return,
            };
            if let Ok(mut g) = video_child.lock() {
                *g = Some(child);
            }
            let frame_bytes = (tw as usize) * (th as usize) * 3;
            let mut buf = vec![0u8; frame_bytes];
            if stdout.read_exact(&mut buf).is_ok() && !stop_flag.load(Ordering::Relaxed) {
                let img = ColorImage::from_rgb([tw as usize, th as usize], &buf);
                if let Ok(mut s) = shared.lock() {
                    s.image = Some(img);
                    s.timestamp = ts;
                    s.generation = gen;
                    s.eof = false;
                    s.error = None;
                }
            }
            if let Ok(mut g) = video_child.lock() {
                if let Some(mut c) = g.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
        });
    }

    fn spawn_audio(
        ffplay: &Path,
        src: &Path,
        start_secs: f64,
        volume: u8,
        audio_slot: &Arc<Mutex<Option<Child>>>,
    ) {
        let args = build_audio_preview_args(src, start_secs, volume);
        if let Ok(c) = cmd_no_window(ffplay)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Ok(mut g) = audio_slot.lock() {
                *g = Some(c);
            }
        }
    }

    fn start_playback(&mut self, tools: &Tools, volume: u8, muted: bool) {
        let Some(src) = self.source.clone() else { return };
        let Some(ffmpeg) = tools.ffmpeg.clone() else {
            self.error_msg = Some("ffmpeg not found".into());
            return;
        };
        self.stop();

        if self.position >= (self.duration - 0.15).max(0.0) {
            self.position = 0.0;
        }

        self.playing = true;
        self.error_msg = None;
        self.last_audio_vol = volume;
        self.last_audio_muted = muted;
        self.generation = self.generation.wrapping_add(1);
        let gen = self.generation;

        // Use lighter proxy dimensions during active playback so 4K/60fps clips play smoothly
        let (tw, th) = playback_proxy_dimensions(self.src_w, self.src_h, self.framing);
        let start_secs = self.position;
        let framing = self.framing;
        let src_w = self.src_w;
        let src_h = self.src_h;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let video_child = Arc::new(Mutex::new(None));
        let audio_child = Arc::new(Mutex::new(None));

        if self.audio_enabled && !muted && volume > 0 && self.has_audio {
            if let Some(ref ffplay) = tools.ffplay {
                Self::spawn_audio(ffplay, &src, start_secs, volume, &audio_child);
            }
        }

        self.active = Some(ActivePlayback {
            stop_flag: Arc::clone(&stop_flag),
            video_child: Arc::clone(&video_child),
            audio_child: Arc::clone(&audio_child),
        });

        let shared = Arc::clone(&self.shared);
        let frame_dur = Duration::from_secs_f64(1.0 / PREVIEW_FPS as f64);

        std::thread::spawn(move || {
            // Try hardware-accelerated decode first; if it yields 0 frames (unsupported driver/codec),
            // automatically fall back to software decode transparently.
            let mut decoded_any = false;
            for use_hw in [true, false] {
                if stop_flag.load(Ordering::Relaxed) || decoded_any {
                    break;
                }
                let args = build_video_preview_args_ext(
                    &src,
                    start_secs,
                    tw,
                    th,
                    PREVIEW_FPS,
                    framing,
                    src_w,
                    src_h,
                    false,
                    use_hw,
                );
                let child = cmd_no_window(&ffmpeg)
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn();
                let mut child = match child {
                    Ok(c) => c,
                    Err(e) => {
                        if !use_hw {
                            if let Ok(mut s) = shared.lock() {
                                s.error = Some(format!("Preview error: {e}"));
                                s.eof = true;
                            }
                        }
                        continue;
                    }
                };
                let mut stdout = match child.stdout.take() {
                    Some(s) => s,
                    None => continue,
                };
                if let Ok(mut g) = video_child.lock() {
                    *g = Some(child);
                }

                let frame_bytes = (tw as usize) * (th as usize) * 3;
                let mut buf = vec![0u8; frame_bytes];
                let started = Instant::now();
                let mut frame_idx: u64 = 0;

                while !stop_flag.load(Ordering::Relaxed) {
                    if stdout.read_exact(&mut buf).is_err() {
                        break;
                    }
                    decoded_any = true;
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }

                    let actual_elapsed = started.elapsed();
                    let target_elapsed = frame_dur.mul_f64(frame_idx as f64);

                    // Drop late frames: if decode/pipe fell more than 1.5 frame intervals behind
                    // wall clock (audio), skip RGB->ColorImage conversion and texture upload so
                    // playback stays locked to real time instead of lagging behind audio.
                    let behind = actual_elapsed.saturating_sub(target_elapsed);
                    let late = frame_idx > 0 && behind > frame_dur.mul_f64(1.5);

                    if !late {
                        if target_elapsed > actual_elapsed {
                            let sleep_d = target_elapsed - actual_elapsed;
                            if sleep_d > Duration::from_millis(2) {
                                std::thread::sleep(sleep_d);
                            }
                        }
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let ts = start_secs + (frame_idx as f64 / PREVIEW_FPS as f64);
                        let img = ColorImage::from_rgb([tw as usize, th as usize], &buf);
                        if let Ok(mut s) = shared.lock() {
                            s.image = Some(img);
                            s.timestamp = ts;
                            s.generation = gen.wrapping_add(frame_idx + 1);
                            s.eof = false;
                            s.error = None;
                        }
                    }
                    frame_idx += 1;
                }

                if let Ok(mut g) = video_child.lock() {
                    if let Some(mut c) = g.take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                }
            }

            if !stop_flag.load(Ordering::Relaxed) {
                if let Ok(mut s) = shared.lock() {
                    s.eof = true;
                }
            }
            if let Ok(mut g) = audio_child.lock() {
                if let Some(mut c) = g.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
        });
    }

    /// Render the playable video preview + controls.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        tools: &Tools,
        volume: u8,
        muted: bool,
        display_size: Vec2,
        show_use_frame_btn: bool,
    ) -> PreviewUiResponse {
        let mut resp = PreviewUiResponse {
            position: self.position,
            use_frame_clicked: false,
            jumped: false,
        };

        // Sync volume/mute changes while playing without restarting video stream
        if self.playing && (volume != self.last_audio_vol || muted != self.last_audio_muted) {
            self.last_audio_vol = volume;
            self.last_audio_muted = muted;
            if let Some(ref active) = self.active {
                active.kill_audio_only_async();
                if self.audio_enabled && !muted && volume > 0 && self.has_audio {
                    if let (Some(ffplay), Some(src)) =
                        (tools.ffplay.as_deref(), self.source.as_deref())
                    {
                        Self::spawn_audio(ffplay, src, self.position, volume, &active.audio_child);
                    }
                }
            }
        }

        // Upload any new decoded frame from background thread
        let mut hit_eof = false;
        if let Ok(mut s) = self.shared.lock() {
            if let Some(err) = s.error.take() {
                self.error_msg = Some(err);
            }
            if s.generation != self.last_uploaded_gen {
                if let Some(img) = s.image.take() {
                    match &mut self.texture {
                        Some(t) => t.set(img, TextureOptions::LINEAR),
                        None => {
                            self.texture = Some(ctx.load_texture(
                                self.tex_id,
                                img,
                                TextureOptions::LINEAR,
                            ));
                        }
                    }
                    self.last_uploaded_gen = s.generation;
                    if !self.scrubbing {
                        self.position = s.timestamp.clamp(0.0, self.duration.max(0.1));
                    }
                }
            }
            if s.eof && self.playing {
                hit_eof = true;
                s.eof = false;
            }
        }
        if hit_eof {
            self.playing = false;
            if let Some(a) = self.active.take() {
                a.kill_all_async();
            }
        }
        if self.playing {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        // Video frame canvas
        let (rect, response) = ui.allocate_exact_size(display_size, egui::Sense::click());
        ui.painter().rect_filled(rect, CornerRadius::same(8), BG_OBSIDIAN);
        if let Some(ref tex) = self.texture {
            let tex_sz = tex.size_vec2();
            let scale = (display_size.x / tex_sz.x).min(display_size.y / tex_sz.y);
            let draw_sz = tex_sz * scale;
            let draw_rect = egui::Rect::from_center_size(rect.center(), draw_sz);
            ui.painter().image(
                tex.id(),
                draw_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            let msg = if self.source.is_some() {
                "Loading preview..."
            } else {
                "Select a video to preview"
            };
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                msg,
                egui::FontId::proportional(13.0),
                TEXT_MUTED,
            );
        }
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );

        let has_src = self.source.is_some();
        if response.clicked() && has_src {
            if self.playing {
                self.stop();
            } else {
                self.start_playback(tools, volume, muted);
            }
        }

        // Controls bar
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let play_btn = if self.playing {
                egui::Button::new(RichText::new("Pause").strong().color(Color32::BLACK))
                    .fill(ACCENT)
                    .corner_radius(CornerRadius::same(6))
            } else {
                egui::Button::new(RichText::new("Play").strong().color(TEXT_MAIN))
                    .fill(CARD_BG_ALT)
                    .corner_radius(CornerRadius::same(6))
            };
            if ui.add_enabled(has_src, play_btn).clicked() {
                if self.playing {
                    self.stop();
                } else {
                    self.start_playback(tools, volume, muted);
                }
            }
            if ui.add_enabled(has_src, egui::Button::new("-5s")).clicked() {
                let target = (self.position - 5.0).max(0.0);
                self.seek_to(target, tools, volume, muted, self.playing);
                resp.jumped = true;
            }
            if ui.add_enabled(has_src, egui::Button::new("+5s")).clicked() {
                let target = (self.position + 5.0).min((self.duration - 0.1).max(0.0));
                self.seek_to(target, tools, volume, muted, self.playing);
                resp.jumped = true;
            }

            let audio_label = if !self.audio_enabled || muted || volume == 0 {
                "Audio: Off"
            } else {
                "Audio: On"
            };
            if ui
                .add_enabled(has_src && self.has_audio, egui::Button::new(audio_label))
                .on_hover_text("Toggle preview audio (uses preview volume slider)")
                .clicked()
            {
                self.audio_enabled = !self.audio_enabled;
                if self.playing {
                    if let Some(ref active) = self.active {
                        active.kill_audio_only_async();
                        if self.audio_enabled && !muted && volume > 0 {
                            if let (Some(ffplay), Some(src)) =
                                (tools.ffplay.as_deref(), self.source.as_deref())
                            {
                                Self::spawn_audio(
                                    ffplay,
                                    src,
                                    self.position,
                                    volume,
                                    &active.audio_child,
                                );
                            }
                        }
                    }
                }
            }

            if show_use_frame_btn {
                if ui
                    .add_enabled(
                        has_src,
                        egui::Button::new(RichText::new("Use Frame").strong().color(Color32::BLACK))
                            .fill(ACCENT),
                    )
                    .on_hover_text("Pause and capture this exact timestamp for your thumbnail")
                    .clicked()
                {
                    self.stop();
                    resp.use_frame_clicked = true;
                }
            }
        });

        // Scrub timeline slider
        ui.horizontal(|ui| {
            let max_d = self.duration.max(0.1);
            let mut pos = self.position.clamp(0.0, max_d);
            ui.spacing_mut().slider_width = (display_size.x - 108.0).max(80.0);
            let slider = ui.add_enabled(
                has_src,
                egui::Slider::new(&mut pos, 0.0..=max_d).show_value(false),
            );
            ui.label(
                RichText::new(format!("{} / {}", fmt_ts(pos), fmt_ts(self.duration)))
                    .size(11.0)
                    .monospace()
                    .color(TEXT_MUTED),
            );

            if slider.dragged() {
                self.scrubbing = true;
                self.position = pos;
                let should_req = self
                    .last_scrub_req
                    .map(|t| t.elapsed() >= Duration::from_millis(90))
                    .unwrap_or(true);
                if should_req && !self.playing {
                    self.last_scrub_req = Some(Instant::now());
                    self.request_still_frame(tools);
                }
            }
            if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                self.scrubbing = false;
                self.position = pos;
                if self.playing {
                    self.start_playback(tools, volume, muted);
                } else {
                    self.request_still_frame(tools);
                }
                resp.jumped = true;
            }
        });

        if let Some(ref err) = self.error_msg {
            ui.label(RichText::new(err).size(11.0).color(crate::theme::COLOR_ERR));
        }

        resp.position = self.position;
        resp
    }
}

impl Drop for VideoPreviewPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}
