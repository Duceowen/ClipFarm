//! YouTube Shorts Remix: find kills, explosions and peak-action moments in a video,
//! cut them down to a short vertical highlight reel (2:00 max by default) and export
//! it as a 1080x1920 MP4 ready for YouTube Shorts.
//!
//! Works fully offline: audio impact spikes (RMS bursts above the video's own baseline)
//! are fused with the fast keyframe visual-action scoring used by the local AI features.
//! The optional Ollama picker only runs when Local AI is enabled.

use crate::config::TransitionPreset;
use crate::ffmpeg::{cmd_no_window, decode_audio_pcm_f32, probe_video, EncoderKind, VideoInfo};
use chrono::Local;
use image::imageops::{self, FilterType};
use image::{Rgba, RgbaImage};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const SHORT_W: u32 = 1080;
pub const SHORT_H: u32 = 1920;
pub const DEFAULT_MAX_SECS: f64 = 120.0;
pub const LEAD_IN_SECS: f64 = 2.5;
pub const TAIL_OUT_SECS: f64 = 4.0;
/// Transition length used for Quick Fade / Flash White between highlights.
pub const SHORT_TRANSITION_SECS: f64 = 0.3;
const BIN_SECS: f64 = 0.5;
const AUDIO_SR: u32 = 8000;

// ---------------------------------------------------------------- highlights

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeakKind {
    Explosion,
    Impact,
    Action,
}

impl PeakKind {
    pub fn label(self) -> &'static str {
        match self {
            PeakKind::Explosion => "Explosion / Peak",
            PeakKind::Impact => "Loud Impact",
            PeakKind::Action => "Visual Action",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Highlight {
    pub start: f64,
    pub end: f64,
    pub peak: f64,
    /// Combined score, 0..1.
    pub score: f32,
    pub audio: f32,
    pub visual: f32,
    pub kind: PeakKind,
    pub included: bool,
    pub ai_reason: String,
}

impl Highlight {
    pub fn len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderMode {
    Chronological,
    HookFirst,
}

impl OrderMode {
    pub fn label(self) -> &'static str {
        match self {
            OrderMode::Chronological => "Chronological",
            OrderMode::HookFirst => "Best hook first, biggest finale last",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FramingMode {
    CenterCrop,
    BlurredBackground,
}

impl FramingMode {
    pub fn label(self) -> &'static str {
        match self {
            FramingMode::CenterCrop => "Center Crop (9:16 Fill)",
            FramingMode::BlurredBackground => "Blurred Background (Fit 16:9 in 9:16)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
    /// All detected candidate windows in time order (included = chosen by the budget).
    pub highlights: Vec<Highlight>,
    pub audio_bins: usize,
    pub visual_samples: usize,
    pub scan_secs: f64,
}

fn median(v: &[f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    s[s.len() / 2]
}


/// Per-bin RMS loudness of mono PCM.
pub fn rms_bins(samples: &[f32], sample_rate: u32, bin_secs: f64) -> Vec<f32> {
    if samples.is_empty() || sample_rate == 0 {
        return Vec::new();
    }
    let win = ((sample_rate as f64) * bin_secs).round().max(1.0) as usize;
    let n = (samples.len() + win - 1) / win;
    let mut out = Vec::with_capacity(n);
    for b in 0..n {
        let s = b * win;
        let e = ((b + 1) * win).min(samples.len());
        if e <= s {
            break;
        }
        let sum: f64 = samples[s..e].iter().map(|&x| (x as f64) * (x as f64)).sum();
        out.push((sum / (e - s) as f64).sqrt() as f32);
    }
    out
}

/// Normalizes a curve against its own baseline: 0 at/below the median, 1 at the loud/bright top.
/// Adds a little weight to sudden rises (onsets), which mark impacts and explosions.
pub fn burst_scores(curve: &[f32]) -> Vec<f32> {
    if curve.is_empty() {
        return Vec::new();
    }
    let base = median(curve);
    // Use the peak level (not a high percentile): short bursts are often well under 3% of a
    // long video, so a percentile would land on the baseline and amplify tiny ripples.
    // The floor keeps a flat, uniformly loud track from being stretched into fake peaks.
    let peak = curve.iter().cloned().fold(base, f32::max);
    let top = peak.max(base * 2.0).max(base + 0.02);
    let span = (top - base).max(1e-6);
    let mut onset = vec![0f32; curve.len()];
    for i in 1..curve.len() {
        onset[i] = (curve[i] - curve[i - 1]).max(0.0);
    }
    // Scale onsets against the loudness span too, so tiny baseline ripples in an otherwise
    // quiet recording are not amplified into fake impacts when real bursts are rare.
    let onset_peak = onset.iter().cloned().fold(0.0f32, f32::max);
    let onset_top = onset_peak.max(span * 0.5).max(1e-6);
    (0..curve.len())
        .map(|i| {
            let level = ((curve[i] - base) / span).clamp(0.0, 1.0);
            let rise = (onset[i] / onset_top).clamp(0.0, 1.0);
            (0.75 * level + 0.25 * rise).clamp(0.0, 1.0)
        })
        .collect()
}

/// Spreads sampled (time, score) values onto fixed bins by nearest sample, then burst-normalizes.
fn visual_bins(samples: &[(f64, f32)], bins: usize) -> Vec<f32> {
    if samples.is_empty() || bins == 0 {
        return vec![0.0; bins];
    }
    let mut curve = vec![0f32; bins];
    for b in 0..bins {
        let t = (b as f64 + 0.5) * BIN_SECS;
        let mut best = 0usize;
        let mut best_d = f64::MAX;
        for (i, (ts, _)) in samples.iter().enumerate() {
            let d = (ts - t).abs();
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        curve[b] = samples[best].1;
    }
    burst_scores(&curve)
}

#[derive(Debug, Clone)]
pub struct Peak {
    pub time: f64,
    pub score: f32,
    pub audio: f32,
    pub visual: f32,
}

/// Fuses audio + visual burst curves (either may be empty) into combined per-bin scores.
pub fn fuse_scores(audio: &[f32], visual: &[f32], bins: usize) -> Vec<f32> {
    (0..bins)
        .map(|i| {
            let a = audio.get(i).copied();
            let v = visual.get(i).copied();
            match (a, v) {
                (Some(a), Some(v)) => (0.5 * a + 0.5 * v + 0.2 * a * v).min(1.0),
                (Some(a), None) => a,
                (None, Some(v)) => v,
                (None, None) => 0.0,
            }
        })
        .collect()
}

/// Local maxima of the combined curve, kept strongest-first with a minimum spacing, returned
/// in time order.
pub fn find_peaks(combined: &[f32], audio: &[f32], visual: &[f32], min_gap_secs: f64) -> Vec<Peak> {
    let n = combined.len();
    if n == 0 {
        return Vec::new();
    }
    let mut cand: Vec<usize> = Vec::new();
    for i in 0..n {
        let c = combined[i];
        if c < 0.18 {
            continue;
        }
        let left_ok = (i == 0 || combined[i - 1] <= c) && (i < 2 || combined[i - 2] <= c);
        let right_ok = (i + 1 >= n || combined[i + 1] <= c) && (i + 2 >= n || combined[i + 2] < c || combined[i + 1] < c);
        if left_ok && right_ok {
            cand.push(i);
        }
    }
    if cand.is_empty() {
        // Flat-ish video: still offer the strongest bins.
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| combined[b].partial_cmp(&combined[a]).unwrap_or(std::cmp::Ordering::Equal));
        cand = order.into_iter().take(12).collect();
    }
    cand.sort_by(|&a, &b| {
        combined[b]
            .partial_cmp(&combined[a])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    let gap_bins = (min_gap_secs / BIN_SECS).round() as usize;
    let mut chosen: Vec<usize> = Vec::new();
    for i in cand {
        if chosen.iter().all(|&j| (i as isize - j as isize).unsigned_abs() >= gap_bins.max(1)) {
            chosen.push(i);
        }
    }
    chosen.sort_unstable();
    chosen
        .into_iter()
        .map(|i| Peak {
            time: (i as f64 + 0.5) * BIN_SECS,
            score: combined[i],
            audio: audio.get(i).copied().unwrap_or(0.0),
            visual: visual.get(i).copied().unwrap_or(0.0),
        })
        .collect()
}

fn kind_of(audio: f32, visual: f32, has_audio: bool) -> PeakKind {
    if has_audio && audio >= 0.45 && visual >= 0.4 {
        PeakKind::Explosion
    } else if has_audio && audio >= 0.5 && audio > visual {
        PeakKind::Impact
    } else if visual >= audio || !has_audio {
        PeakKind::Action
    } else {
        PeakKind::Impact
    }
}

/// Builds highlight windows around peaks (lead-in before, payoff after), clamped to the video,
/// merging windows that overlap or touch.
pub fn build_windows(peaks: &[Peak], duration: f64, lead: f64, tail: f64, has_audio: bool) -> Vec<Highlight> {
    let mut wins: Vec<Highlight> = peaks
        .iter()
        .map(|p| Highlight {
            start: (p.time - lead).max(0.0),
            end: (p.time + tail).min(duration.max(0.0)),
            peak: p.time.clamp(0.0, duration.max(0.0)),
            score: p.score,
            audio: p.audio,
            visual: p.visual,
            kind: kind_of(p.audio, p.visual, has_audio),
            included: false,
            ai_reason: String::new(),
        })
        .filter(|h| h.len() >= 0.5)
        .collect();
    wins.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged: Vec<Highlight> = Vec::new();
    for w in wins {
        if let Some(last) = merged.last_mut() {
            if w.start <= last.end + 0.05 {
                last.end = last.end.max(w.end);
                if w.score > last.score {
                    last.score = w.score;
                    last.peak = w.peak;
                    last.audio = w.audio;
                    last.visual = w.visual;
                    last.kind = w.kind;
                }
                continue;
            }
        }
        merged.push(w);
    }
    merged
}

/// Pure selection: builds candidate windows from audio RMS bins + visual (time, score) samples.
pub fn detect_highlights(
    audio_rms: &[f32],
    visual_samples: &[(f64, f32)],
    duration: f64,
) -> Vec<Highlight> {
    let bins_from_dur = ((duration / BIN_SECS).ceil() as usize).max(1);
    let has_audio = audio_rms.iter().any(|&r| r > 1e-4);
    let audio = if has_audio { burst_scores(audio_rms) } else { Vec::new() };
    let visual = if visual_samples.is_empty() {
        Vec::new()
    } else {
        visual_bins(visual_samples, bins_from_dur)
    };
    let bins = bins_from_dur
        .max(audio.len())
        .max(visual.len());
    let combined = fuse_scores(&audio, &visual, bins);
    let peaks = find_peaks(&combined, &audio, &visual, LEAD_IN_SECS + TAIL_OUT_SECS - 0.5);
    let mut wins = build_windows(&peaks, duration, LEAD_IN_SECS, TAIL_OUT_SECS, has_audio);
    if wins.is_empty() && duration > 0.5 {
        // Nothing stood out: fall back to evenly spaced windows so the user still gets a remix.
        let step = (LEAD_IN_SECS + TAIL_OUT_SECS).max(1.0);
        let mut t = step * 0.5;
        let mut fb = Vec::new();
        while t < duration {
            fb.push(Peak { time: t, score: 0.1, audio: 0.0, visual: 0.0 });
            t += step * 1.5;
        }
        wins = build_windows(&fb, duration, LEAD_IN_SECS, TAIL_OUT_SECS, has_audio);
    }
    wins
}

// ---------------------------------------------------------------- budget & ordering

pub fn transition_overlap(transition: TransitionPreset, count: usize) -> f64 {
    if transition.xfade_name().is_some() && count > 1 {
        (count - 1) as f64 * SHORT_TRANSITION_SECS
    } else {
        0.0
    }
}

/// Total play time of the included highlights (minus transition overlaps).
pub fn included_total(list: &[Highlight], transition: TransitionPreset) -> f64 {
    let inc: Vec<&Highlight> = list.iter().filter(|h| h.included).collect();
    let sum: f64 = inc.iter().map(|h| h.len()).sum();
    (sum - transition_overlap(transition, inc.len())).max(0.0)
}

/// Selects the highest-scoring windows that fit within max_secs, trimming the single best
/// window around its peak if even that one is longer than the budget. Sets included flags.
pub fn fit_to_budget(list: &mut [Highlight], max_secs: f64, transition: TransitionPreset) {
    let max_secs = max_secs.max(1.0);
    for h in list.iter_mut() {
        h.included = false;
    }
    let mut order: Vec<usize> = (0..list.len()).collect();
    order.sort_by(|&a, &b| {
        list[b]
            .score
            .partial_cmp(&list[a].score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    let overlap = if transition.xfade_name().is_some() { SHORT_TRANSITION_SECS } else { 0.0 };
    let mut total = 0.0;
    let mut count = 0usize;
    for i in order {
        let cost = list[i].len() - if count > 0 { overlap } else { 0.0 };
        if total + cost <= max_secs + 1e-6 {
            list[i].included = true;
            total += cost;
            count += 1;
        }
    }
    if count == 0 && !list.is_empty() {
        // Every window is longer than the budget: trim the best one around its peak.
        let best = (0..list.len())
            .max_by(|&a, &b| list[a].score.partial_cmp(&list[b].score).unwrap_or(std::cmp::Ordering::Equal))
            .unwrap_or(0);
        let h = &mut list[best];
        let lead = (h.peak - h.start).min(max_secs * 0.4);
        let s = (h.peak - lead).max(h.start);
        h.start = s;
        h.end = (s + max_secs).min(h.end);
        h.included = true;
    }
}

/// Orders the list in place. Chronological sorts by start time. Hook-first puts the strongest
/// included moment first and the next strongest included moment last, with the rest chronological.
pub fn apply_order(list: &mut Vec<Highlight>, mode: OrderMode) {
    list.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    if mode == OrderMode::Chronological {
        return;
    }
    let inc: Vec<usize> = (0..list.len()).filter(|&i| list[i].included).collect();
    if inc.len() < 2 {
        return;
    }
    let by_score = |a: &usize, b: &usize| {
        list[*b]
            .score
            .partial_cmp(&list[*a].score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(b))
    };
    let mut ranked = inc.clone();
    ranked.sort_by(by_score);
    let hook = ranked[0];
    let finale = ranked[1];
    let snapshot = list.clone();
    let mut out: Vec<Highlight> = Vec::with_capacity(list.len());
    out.push(snapshot[hook].clone());
    for (i, h) in snapshot.iter().enumerate() {
        if i != hook && i != finale {
            out.push(h.clone());
        }
    }
    out.push(snapshot[finale].clone());
    *list = out;
}

/// Nudges one edge of a highlight by delta seconds, keeping it inside the video and >= 0.5s long.
pub fn nudge(h: &mut Highlight, start_delta: f64, end_delta: f64, duration: f64) {
    let mut s = (h.start + start_delta).clamp(0.0, duration.max(0.0));
    let mut e = (h.end + end_delta).clamp(0.0, duration.max(0.0));
    if e - s < 0.5 {
        if start_delta != 0.0 {
            s = (e - 0.5).max(0.0);
        } else {
            e = (s + 0.5).min(duration.max(0.5));
        }
    }
    h.start = s;
    h.end = e;
}

// ---------------------------------------------------------------- scanning

fn cancelled(c: Option<&AtomicBool>) -> bool {
    c.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
}

/// Scans a video for highlight moments (audio impacts + visual action). Offline, no AI needed.
pub fn scan_video(
    ffmpeg: &Path,
    ffprobe: &Path,
    video: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<ScanResult, String> {
    let t0 = std::time::Instant::now();
    let info = probe_video(ffprobe, video)?;
    let duration = info.duration;
    if duration <= 0.3 {
        return Err("Could not read the video duration.".to_string());
    }
    let audio_rms = if info.has_audio {
        decode_audio_pcm_f32(ffmpeg, video, AUDIO_SR)
            .map(|s| rms_bins(&s, AUDIO_SR, BIN_SECS))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    if cancelled(cancel) {
        return Err("Cancelled.".to_string());
    }
    // Denser than the AI sampler: ~1 keyframe every 1-4s, fallback ~2 samples per second.
    let want = ((duration / 0.5).ceil() as usize).clamp(24, 4000);
    let frames = crate::ollama::sample_candidates(ffmpeg, video, 0.0, duration, want, 8, cancel);
    if cancelled(cancel) {
        return Err("Cancelled.".to_string());
    }
    let visual: Vec<(f64, f32)> = frames
        .iter()
        .map(|(t, img)| (*t, crate::ollama::action_score(img)))
        .collect();
    let highlights = detect_highlights(&audio_rms, &visual, duration);
    Ok(ScanResult {
        duration,
        width: info.width,
        height: info.height,
        fps: info.fps,
        has_audio: info.has_audio,
        highlights,
        audio_bins: audio_rms.len(),
        visual_samples: visual.len(),
        scan_secs: t0.elapsed().as_secs_f64(),
    })
}

// ---------------------------------------------------------------- 9:16 framing

fn even_i(v: f64) -> i64 {
    let r = v.round() as i64;
    r - (r & 1)
}

/// Crop rectangle (x, y, w, h) for a 9:16 fill of a src_w x src_h frame.
/// pan: -1.0 = far left, 0.0 = center, +1.0 = far right (horizontal);
/// for sources taller than 9:16 the pan shifts vertically instead.
pub fn crop_rect_9_16(src_w: u32, src_h: u32, pan: f32) -> (u32, u32, u32, u32) {
    let sw = src_w.max(2) as f64;
    let sh = src_h.max(2) as f64;
    let pan = pan.clamp(-1.0, 1.0) as f64;
    let target = 9.0 / 16.0;
    if sw / sh > target {
        let ch = even_i(sh).max(2);
        let cw = even_i(sh * target).max(2).min(ch * 9 / 16 + 2);
        let cw = cw.min(even_i(sw));
        let max_x = (even_i(sw) - cw).max(0) as f64;
        let x = even_i(max_x * (pan + 1.0) / 2.0).clamp(0, max_x as i64);
        (x as u32, 0, cw as u32, ch as u32)
    } else {
        let cw = even_i(sw).max(2);
        let ch = even_i(sw / target).max(2).min(even_i(sh));
        let max_y = (even_i(sh) - ch).max(0) as f64;
        let y = even_i(max_y * (pan + 1.0) / 2.0).clamp(0, max_y as i64);
        (0, y as u32, cw as u32, ch as u32)
    }
}

/// Video filter chain that turns one highlight into a 1080x1920 vertical frame.
pub fn framing_filter(mode: FramingMode, src_w: u32, src_h: u32, pan: f32) -> String {
    framing_filter_tagged(mode, src_w, src_h, pan, "")
}

/// Same as framing_filter, with a suffix on internal split labels so several segments can share
/// one filtergraph without label collisions.
fn framing_filter_tagged(mode: FramingMode, src_w: u32, src_h: u32, pan: f32, tag: &str) -> String {
    match mode {
        FramingMode::CenterCrop => {
            let (x, y, w, h) = crop_rect_9_16(src_w, src_h, pan);
            format!("crop={w}:{h}:{x}:{y},scale={SHORT_W}:{SHORT_H}:flags=lanczos,setsar=1")
        }
        FramingMode::BlurredBackground => format!(
            "split=2[bg{tag}][fg{tag}];[bg{tag}]scale={SHORT_W}:{SHORT_H}:force_original_aspect_ratio=increase,crop={SHORT_W}:{SHORT_H},gblur=sigma=30[bgb{tag}];[fg{tag}]scale={SHORT_W}:{SHORT_H}:force_original_aspect_ratio=decrease[fgf{tag}];[bgb{tag}][fgf{tag}]overlay=(W-w)/2:(H-h)/2,setsar=1"
        ),
    }
}

/// Renders a 9:16 preview image (270x480) of a source frame with the chosen framing.
pub fn render_preview(src: &RgbaImage, mode: FramingMode, pan: f32) -> RgbaImage {
    let (pw, ph) = (270u32, 480u32);
    match mode {
        FramingMode::CenterCrop => {
            let (x, y, w, h) = crop_rect_9_16(src.width(), src.height(), pan);
            let w = w.min(src.width().saturating_sub(x)).max(1);
            let h = h.min(src.height().saturating_sub(y)).max(1);
            imageops::crop_imm(src, x, y, w, h)
                .to_image()
                .pipe_resize(pw, ph)
        }
        FramingMode::BlurredBackground => {
            let (sw, sh) = (src.width().max(1) as f32, src.height().max(1) as f32);
            let cover = (pw as f32 / sw).max(ph as f32 / sh);
            let bw = ((sw * cover).ceil() as u32).max(pw);
            let bh = ((sh * cover).ceil() as u32).max(ph);
            let big = imageops::resize(src, bw, bh, FilterType::Triangle);
            let bx = (bw - pw) / 2;
            let by = (bh - ph) / 2;
            let bg = imageops::crop_imm(&big, bx, by, pw, ph).to_image();
            let mut bg = imageops::blur(&bg, 6.0);
            for p in bg.pixels_mut() {
                p[0] = (p[0] as f32 * 0.7) as u8;
                p[1] = (p[1] as f32 * 0.7) as u8;
                p[2] = (p[2] as f32 * 0.7) as u8;
            }
            let fit = (pw as f32 / sw).min(ph as f32 / sh);
            let fw = ((sw * fit).round() as u32).clamp(1, pw);
            let fh = ((sh * fit).round() as u32).clamp(1, ph);
            let fg = imageops::resize(src, fw, fh, FilterType::Triangle);
            imageops::overlay(&mut bg, &fg, ((pw - fw) / 2) as i64, ((ph - fh) / 2) as i64);
            bg
        }
    }
}

trait PipeResize {
    fn pipe_resize(self, w: u32, h: u32) -> RgbaImage;
}
impl PipeResize for RgbaImage {
    fn pipe_resize(self, w: u32, h: u32) -> RgbaImage {
        imageops::resize(&self, w, h, FilterType::Triangle)
    }
}

// ---------------------------------------------------------------- export

#[derive(Clone, Default)]
pub struct JobControl {
    pub cancel: Arc<AtomicBool>,
    pid: Arc<Mutex<Option<u32>>>,
}

impl JobControl {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(pid) = *self.pid.lock().unwrap_or_else(|e| e.into_inner()) {
            kill_pid(pid);
        }
    }
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let _ = cmd_no_window("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
}

#[derive(Debug, Clone)]
pub struct ShortSegment {
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone)]
pub struct ShortJob {
    pub ffmpeg: PathBuf,
    pub source: PathBuf,
    pub info: VideoInfo,
    pub segments: Vec<ShortSegment>,
    pub output_dir: PathBuf,
    pub framing: FramingMode,
    pub pan: f32,
    pub transition: TransitionPreset,
    pub keep_game_audio: bool,
    pub game_audio_volume: f32,
    pub music_path: Option<PathBuf>,
    pub music_volume: f32,
    pub audio_normalize_enabled: bool,
    pub encoder: EncoderKind,
}

fn safe_stem(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    let t = out.trim_matches('_');
    if t.is_empty() { "video".to_string() } else { t.to_string() }
}

/// Builds the filtergraph for a Short. Exposed for tests.
pub fn build_short_filter(job: &ShortJob) -> (String, String, Option<String>, f64) {
    let n = job.segments.len();
    let fps = job.info.fps.round().clamp(24.0, 60.0) as u32;
    let has_music = job.music_path.as_ref().map(|p| p.is_file()).unwrap_or(false);
    // Always produce an audio track: game audio if kept and present, otherwise silence
    // (music replaces/mixes with it below).
    let use_game = job.keep_game_audio && job.info.has_audio;
    let mut fc = String::new();
    let durs: Vec<f64> = job.segments.iter().map(|s| (s.end - s.start).max(0.2)).collect();
    for i in 0..n {
        fc.push_str(&format!(
            "[{i}:v:0]setpts=PTS-STARTPTS,{},fps={fps},format=yuv420p[v{i}];\n",
            framing_filter_tagged(job.framing, job.info.width, job.info.height, job.pan, &i.to_string())
        ));
        if use_game {
            fc.push_str(&format!(
                "[{i}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS[a{i}];\n"
            ));
        }
    }
    // Video chain (always), plus the game-audio chain ONLY when game audio is kept and present.
    // When game audio is off, no per-segment audio pads or acrossfade chains are created, so
    // nothing can be left unconnected; music (or silence) supplies the soundtrack instead.
    let (mut cur_v, cur_a, total) = if n == 1 {
        ("[v0]".to_string(), if use_game { Some("[a0]".to_string()) } else { None }, durs[0])
    } else if let Some(xf) = job.transition.xfade_name() {
        let mut pv = "[v0]".to_string();
        let mut pa = "[a0]".to_string();
        let mut acc = durs[0];
        for i in 1..n {
            let d = SHORT_TRANSITION_SECS.min(acc * 0.45).min(durs[i] * 0.45).max(0.05);
            let offset = (acc - d).max(0.01);
            fc.push_str(&format!("{pv}[v{i}]xfade=transition={xf}:duration={d:.3}:offset={offset:.3}[xv{i}];
"));
            if use_game {
                fc.push_str(&format!("{pa}[a{i}]acrossfade=d={d:.3}:c1=tri:c2=tri[xa{i}];
"));
                pa = format!("[xa{i}]");
            }
            pv = format!("[xv{i}]");
            acc = offset + durs[i];
        }
        (pv, if use_game { Some(pa) } else { None }, acc)
    } else if use_game {
        let mut inputs = String::new();
        for i in 0..n {
            inputs.push_str(&format!("[v{i}][a{i}]"));
        }
        fc.push_str(&format!("{inputs}concat=n={n}:v=1:a=1[cv][ca];
"));
        ("[cv]".to_string(), Some("[ca]".to_string()), durs.iter().sum())
    } else {
        let mut inputs = String::new();
        for i in 0..n {
            inputs.push_str(&format!("[v{i}]"));
        }
        fc.push_str(&format!("{inputs}concat=n={n}:v=1:a=0[cv];
"));
        ("[cv]".to_string(), None, durs.iter().sum())
    };
    let game_a = if let Some(ga) = cur_a {
        let gvol = job.game_audio_volume.clamp(0.0, 1.5);
        if (gvol - 1.0).abs() > 0.01 {
            fc.push_str(&format!("{ga}volume={gvol:.2}[ga_vol];\n"));
            Some("[ga_vol]".to_string())
        } else {
            Some(ga)
        }
    } else {
        None
    };

    let (mixed_a, is_silent) = if has_music {
        let fade = 1.5f64.min(total * 0.25);
        let fade_st = (total - fade).max(0.0);
        let vol = job.music_volume.clamp(0.0, 1.0);
        fc.push_str(&format!(
            "[{n}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,atrim=0:{total:.3},asetpts=PTS-STARTPTS,volume={vol:.2},afade=t=out:st={fade_st:.3}:d={fade:.3}[mus];\n"
        ));
        match game_a {
            Some(ga) => {
                fc.push_str(&format!(
                    "{ga}[mus]amix=inputs=2:duration=first:dropout_transition=2:normalize=0[amix];\n"
                ));
                (Some("[amix]".to_string()), false)
            }
            None => (Some("[mus]".to_string()), false),
        }
    } else if game_a.is_some() {
        (game_a, false)
    } else {
        // No game audio and no music: one silent track so the Short still has audio.
        fc.push_str(&format!(
            "anullsrc=r=48000:cl=stereo,atrim=0:{total:.3},asetpts=PTS-STARTPTS[asilent];\n"
        ));
        (Some("[asilent]".to_string()), true)
    };

    let final_a: Option<String> = match mixed_a {
        Some(ma) if job.audio_normalize_enabled && !is_silent => {
            fc.push_str(&format!(
                "{ma}{}[aout];\n",
                crate::stitch::AUDIO_LEVELING_FILTER
            ));
            Some("[aout]".to_string())
        }
        other => other,
    };
    fc.push_str(&format!("{cur_v}format=yuv420p[vout];
"));
    cur_v = "[vout]".to_string();
    (fc.trim_end().trim_end_matches(';').to_string(), cur_v, final_a, total)
}

/// Exports the selected highlights as a 1080x1920 Short. Returns the output path.
pub fn export_short<F>(job: &ShortJob, ctl: &JobControl, mut on_progress: F) -> Result<PathBuf, String>
where
    F: FnMut(f32, &str),
{
    if job.segments.is_empty() {
        return Err("Include at least one highlight first.".to_string());
    }
    std::fs::create_dir_all(&job.output_dir).map_err(|e| format!("Could not create output folder: {e}"))?;
    let (fc, map_v, map_a, total) = build_short_filter(job);
    if fc.contains("-filter_complex_script") {
        return Err("Internal filter error.".to_string());
    }

    let mut cmd = cmd_no_window(&job.ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-y", "-v", "error", "-progress", "pipe:1"]);
    for s in &job.segments {
        let start = s.start.max(0.0);
        let dur = (s.end - s.start).max(0.2);
        cmd.args(["-ss", &format!("{start:.3}"), "-t", &format!("{dur:.3}"), "-i"]).arg(&job.source);
    }
    let has_music = job.music_path.as_ref().map(|p| p.is_file()).unwrap_or(false);
    if has_music {
        cmd.args(["-stream_loop", "-1", "-i"]).arg(job.music_path.as_ref().unwrap());
    }

    let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
    // Same FFmpeg 9+ rule as the stitcher: inline -filter_complex, or -/filter_complex file for huge graphs.
    let script_path: Option<PathBuf> = if fc.len() <= 20_000 {
        cmd.arg("-filter_complex").arg(&fc);
        None
    } else {
        let sp = std::env::temp_dir().join(format!("clipfarm_short_fc_{}_{}.txt", std::process::id(), stamp));
        std::fs::write(&sp, &fc).map_err(|e| format!("Failed to write filter script: {e}"))?;
        cmd.arg("-/filter_complex").arg(&sp);
        Some(sp)
    };

    let stem = job
        .source
        .file_stem()
        .and_then(|s| s.to_str())
        .map(safe_stem)
        .unwrap_or_else(|| "video".to_string());
    let mut out_path = job.output_dir.join(format!("{stem}_short_{stamp}.mp4"));
    let mut k = 1;
    while out_path.exists() {
        out_path = job.output_dir.join(format!("{stem}_short_{stamp}_{k}.mp4"));
        k += 1;
    }

    cmd.args(["-map", &map_v]);
    if let Some(a) = &map_a {
        cmd.args(["-map", a]);
    }
    cmd.args(job.encoder.ffmpeg_args());
    cmd.args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]);
    cmd.arg(&out_path);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    on_progress(0.03, &format!("Exporting Short with {}...", job.encoder.display_label()));
    let mut child = cmd.spawn().map_err(|e| format!("Could not start ffmpeg: {e}"))?;
    *ctl.pid.lock().unwrap_or_else(|e| e.into_inner()) = Some(child.id());
    if ctl.is_cancelled() {
        ctl.cancel();
    }
    let stderr_handle = child.stderr.take().map(|p| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = std::io::Read::read_to_string(&mut BufReader::new(p), &mut s);
            s
        })
    });
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if ctl.is_cancelled() {
                let _ = child.kill();
                break;
            }
            if let Some(val) = line.strip_prefix("out_time_us=") {
                if let Ok(us) = val.trim().parse::<f64>() {
                    let secs = us / 1_000_000.0;
                    let pct = (secs / total).clamp(0.0, 0.99) as f32;
                    on_progress(pct, &format!("Encoding Short... {:.0}% ({:.0}s / {:.0}s)", pct * 100.0, secs.min(total), total));
                }
            }
        }
    }
    let status = child.wait().map_err(|e| format!("Failed waiting for ffmpeg: {e}"))?;
    *ctl.pid.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Some(sp) = script_path {
        let _ = std::fs::remove_file(sp);
    }
    let stderr_text = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    if ctl.is_cancelled() {
        let _ = std::fs::remove_file(&out_path);
        return Err("Cancelled.".to_string());
    }
    if !status.success() {
        let _ = std::fs::remove_file(&out_path);
        let tail: String = stderr_text.chars().take(1200).collect();
        return Err(format!("FFmpeg failed (exit {:?}):\n{tail}", status.code()));
    }
    on_progress(1.0, "Done!");
    Ok(out_path)
}

// ---------------------------------------------------------------- optional Ollama picker

pub const MAX_AI_MOMENTS: usize = 16;

#[derive(Debug, Clone)]
pub struct ShortsAiOutcome {
    /// Indices into the highlight list, in the AI's play order.
    pub picks: Vec<usize>,
    pub reasons: Vec<String>,
    pub summary: String,
}

fn sheet_jpeg(frames: &[RgbaImage]) -> Result<Vec<u8>, String> {
    let n = frames.len().clamp(1, MAX_AI_MOMENTS) as u32;
    let cols = if n <= 3 { n } else { 4 };
    let rows = (n + cols - 1) / cols;
    let (tw, th, gap) = (crate::ollama::TILE_W, crate::ollama::TILE_H, crate::ollama::GAP);
    let w = cols * tw + (cols + 1) * gap;
    let h = rows * th + (rows + 1) * gap;
    let mut sheet = RgbaImage::from_pixel(w, h, Rgba([18, 18, 22, 255]));
    for (i, f) in frames.iter().take(MAX_AI_MOMENTS).enumerate() {
        let c = i as u32 % cols;
        let r = i as u32 / cols;
        let x = gap + c * (tw + gap);
        let y = gap + r * (th + gap);
        let fitted = image::DynamicImage::ImageRgba8(f.clone()).resize(tw, th, FilterType::Triangle).to_rgba8();
        imageops::overlay(&mut sheet, &fitted, (x + (tw - fitted.width()) / 2) as i64, (y + (th - fitted.height()) / 2) as i64);
        crate::ollama::draw_badge(&mut sheet, x + 8, y + 8, i + 1);
    }
    crate::ollama::encode_jpeg(&sheet, 85)
}

/// Parses {"picks":[{"n":3,"reason":"..."}], "summary":"..."} (also accepts a plain number list).
pub fn parse_shorts_picks(text: &str, count: usize) -> Result<(Vec<usize>, Vec<String>, String), String> {
    use serde_json::Value;
    let mut picks = Vec::new();
    let mut reasons = Vec::new();
    let mut summary = String::new();
    let mut add = |n: i64, reason: String, picks: &mut Vec<usize>, reasons: &mut Vec<String>| {
        if n >= 1 && (n as usize) <= count {
            let idx = n as usize - 1;
            if !picks.contains(&idx) {
                picks.push(idx);
                reasons.push(reason);
            }
        }
    };
    if let Some(v) = crate::ollama::extract_json_object(text) {
        summary = ["summary", "reason", "overall"]
            .iter()
            .find_map(|k| v.get(*k).and_then(|s| s.as_str()).map(|s| s.trim().to_string()))
            .unwrap_or_default();
        let arr = ["picks", "moments", "order", "selected", "highlights"]
            .iter()
            .find_map(|k| v.get(*k).and_then(|a| a.as_array()));
        if let Some(arr) = arr {
            for item in arr {
                match item {
                    Value::Number(num) => {
                        if let Some(n) = num.as_i64().or_else(|| num.as_f64().map(|f| f.round() as i64)) {
                            add(n, String::new(), &mut picks, &mut reasons);
                        }
                    }
                    Value::String(s) => {
                        if let Ok(n) = s.trim().trim_start_matches('#').parse::<i64>() {
                            add(n, String::new(), &mut picks, &mut reasons);
                        }
                    }
                    Value::Object(o) => {
                        let n = ["n", "number", "index", "moment", "id", "tile"]
                            .iter()
                            .find_map(|k| o.get(*k))
                            .and_then(|x| x.as_i64().or_else(|| x.as_str().and_then(|s| s.trim().parse().ok())));
                        let r = ["reason", "why", "note"]
                            .iter()
                            .find_map(|k| o.get(*k).and_then(|s| s.as_str()))
                            .unwrap_or("")
                            .trim()
                            .chars()
                            .take(140)
                            .collect::<String>();
                        if let Some(n) = n {
                            add(n, r, &mut picks, &mut reasons);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if picks.is_empty() {
        return Err(format!(
            "Couldn't read the AI's picks from: {}",
            text.trim().chars().take(160).collect::<String>()
        ));
    }
    Ok((picks, reasons, summary.chars().take(200).collect()))
}

pub fn prompt_shorts_picks(count: usize, infos: &[String], max_secs: f64, vibe: &str) -> String {
    let vibe_txt = if vibe.trim().is_empty() {
        String::new()
    } else {
        format!(" The creator describes their channel/vibe as: \"{}\".", vibe.trim().chars().take(200).collect::<String>())
    };
    format!(
        "This image is a contact sheet of {count} numbered tiles (1 to {count}). Each tile is the peak moment of a candidate highlight \
detected in a gameplay video, which will be remixed into a vertical YouTube Short of at most {max_secs:.0} seconds. Candidates:\n{}\n\n\
Pick the best kills, explosions and high-impact action moments, and order them for a Short:\n\
- First pick: the strongest instant hook.\n\
- Middle: keep the energy high.\n\
- Last pick: the biggest finale.\n\
Skip dull, empty or repetitive tiles. The total length of your picks should stay within {max_secs:.0} seconds.{vibe_txt} \
Reply with JSON only: {{\"picks\": [{{\"n\": <tile number>, \"reason\": \"<short reason>\"}}], \"summary\": \"<one short sentence>\"}}",
        infos.join("\n")
    )
}

/// Asks the local AI to pick and order highlight moments for a Short.
pub fn ai_pick_moments(
    ffmpeg: &Path,
    video: &Path,
    highlights: &[Highlight],
    max_secs: f64,
    url: &str,
    model: &str,
    cancel: Option<&AtomicBool>,
    vibe: &str,
) -> Result<ShortsAiOutcome, String> {
    if highlights.is_empty() {
        return Err("Scan for highlights first.".to_string());
    }
    // Top candidates by score, shown to the model in time order.
    let mut ranked: Vec<usize> = (0..highlights.len()).collect();
    ranked.sort_by(|&a, &b| highlights[b].score.partial_cmp(&highlights[a].score).unwrap_or(std::cmp::Ordering::Equal));
    ranked.truncate(MAX_AI_MOMENTS);
    ranked.sort_by(|&a, &b| highlights[a].peak.partial_cmp(&highlights[b].peak).unwrap_or(std::cmp::Ordering::Equal));

    let mut frames = Vec::new();
    let mut infos = Vec::new();
    for &i in &ranked {
        if cancelled(cancel) {
            return Err("Cancelled.".to_string());
        }
        let h = &highlights[i];
        let img = crate::ffmpeg::grab_frame_png(ffmpeg, video, h.peak, Some(crate::ollama::TILE_W))
            .ok()
            .and_then(|p| crate::thumbnail::decode_png_rgba(&p).ok())
            .unwrap_or_else(|| RgbaImage::from_pixel(crate::ollama::TILE_W, crate::ollama::TILE_H, Rgba([0, 0, 0, 255])));
        infos.push(format!(
            "{}: at {:.0}s, {:.1}s long, {} (score {:.2})",
            frames.len() + 1,
            h.peak,
            h.len(),
            h.kind.label(),
            h.score
        ));
        frames.push(img);
    }
    let sheet = sheet_jpeg(&frames)?;
    let prompt = prompt_shorts_picks(frames.len(), &infos, max_secs, vibe);
    let text = crate::ollama::generate(
        url,
        model,
        &prompt,
        &[&sheet],
        crate::ollama::AI_TIMEOUT_SECS,
        cancel,
        crate::ollama::ORDER_OPTS,
    )?;
    let (tile_picks, reasons, summary) = parse_shorts_picks(&text, frames.len())?;
    let picks: Vec<usize> = tile_picks.iter().map(|&t| ranked[t]).collect();
    Ok(ShortsAiOutcome { picks, reasons, summary })
}

/// Applies AI picks: chosen highlights become included in the AI's order (hook first),
/// the rest follow un-included in time order. Then trims to the budget if needed.
pub fn apply_ai_picks(list: &mut Vec<Highlight>, outcome: &ShortsAiOutcome, max_secs: f64, transition: TransitionPreset) {
    let snapshot = list.clone();
    let mut out = Vec::with_capacity(snapshot.len());
    for (k, &i) in outcome.picks.iter().enumerate() {
        if let Some(h) = snapshot.get(i) {
            let mut h = h.clone();
            h.included = true;
            h.ai_reason = outcome.reasons.get(k).cloned().unwrap_or_default();
            out.push(h);
        }
    }
    let mut rest: Vec<(usize, Highlight)> = snapshot
        .iter()
        .enumerate()
        .filter(|(i, _)| !outcome.picks.contains(i))
        .map(|(i, h)| (i, h.clone()))
        .collect();
    rest.sort_by(|a, b| a.1.start.partial_cmp(&b.1.start).unwrap_or(std::cmp::Ordering::Equal));
    for (_, mut h) in rest {
        h.included = false;
        h.ai_reason.clear();
        out.push(h);
    }
    // Budget: drop lowest-scoring included picks until it fits, keeping AI order.
    while included_total(&out, transition) > max_secs + 1e-6 {
        let worst = out
            .iter()
            .enumerate()
            .filter(|(_, h)| h.included)
            .min_by(|a, b| a.1.score.partial_cmp(&b.1.score).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i);
        match worst {
            Some(i) if out.iter().filter(|h| h.included).count() > 1 => out[i].included = false,
            _ => break,
        }
    }
    *list = out;
}

#[cfg(test)]
mod filter_graph_tests {
    use super::*;
    use std::collections::HashMap;

    /// Checks that every named pad produced inside the graph is consumed exactly once, and that
    /// the mapped pads exist. Stream specifiers like [0:v:0] are inputs and ignored.
    fn assert_connected(fc: &str, maps: &[&str], ctx: &str) {
        let mut counts: HashMap<String, usize> = HashMap::new();
        let bytes: Vec<char> = fc.chars().collect();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == '[' {
                if let Some(j) = bytes[i + 1..].iter().position(|&c| c == ']') {
                    let label: String = bytes[i + 1..i + 1 + j].iter().collect();
                    if !label.contains(':') {
                        *counts.entry(label).or_insert(0) += 1;
                    }
                    i += j + 2;
                    continue;
                }
            }
            i += 1;
        }
        let mapped: Vec<String> = maps.iter().map(|m| m.trim_matches(|c| c == '[' || c == ']').to_string()).collect();
        for m in &mapped {
            assert!(counts.contains_key(m), "{ctx}: mapped pad [{m}] is never produced\n{fc}");
        }
        for (label, c) in &counts {
            if mapped.contains(label) {
                assert_eq!(*c, 1, "{ctx}: mapped pad [{label}] used {c} times\n{fc}");
            } else {
                assert_eq!(*c, 2, "{ctx}: pad [{label}] appears {c} time(s) (unconnected or duplicated)\n{fc}");
            }
        }
    }

    #[test]
    fn test_short_filtergraphs_all_audio_combinations_connected() {
        let tmp = std::env::temp_dir().join(format!("clipfarm_graph_music_{}.mp3", std::process::id()));
        std::fs::write(&tmp, b"x").unwrap();
        let mut combos = 0;
        for keep in [true, false] {
            for music in [true, false] {
                for transition in [TransitionPreset::InstantCut, TransitionPreset::QuickFade, TransitionPreset::FlashWhite] {
                    for n in [1usize, 2, 9] {
                        for has_audio in [true, false] {
                            for framing in [FramingMode::CenterCrop, FramingMode::BlurredBackground] {
                                let job = ShortJob {
                                    ffmpeg: "ffmpeg".into(),
                                    source: "in.mp4".into(),
                                    info: VideoInfo { duration: 300.0, width: 1920, height: 1080, fps: 60.0, has_audio },
                                    segments: (0..n).map(|k| ShortSegment { start: k as f64 * 20.0, end: k as f64 * 20.0 + 7.0 }).collect(),
                                    output_dir: "out".into(),
                                    framing,
                                    pan: 0.0,
                                    transition,
                                    keep_game_audio: keep,
                                    game_audio_volume: 1.0,
                                    music_path: if music { Some(tmp.clone()) } else { None },
                                    music_volume: 0.35,
                                    audio_normalize_enabled: true,
                                    encoder: EncoderKind::Libx264,
                                };
                                let (fc, v, a, _) = build_short_filter(&job);
                                let ctx = format!("keep={keep} music={music} transition={transition:?} n={n} has_audio={has_audio} framing={framing:?}");
                                let a = a.expect("Short always maps an audio track");
                                assert_connected(&fc, &[&v, &a], &ctx);
                                assert!(!fc.contains("filter_complex_script"), "{ctx}");
                                let use_game = keep && has_audio;
                                if !use_game {
                                    assert!(!fc.contains("acrossfade"), "{ctx}: acrossfade without game audio\n{fc}");
                                    assert!(!fc.contains("[xa"), "{ctx}: [xa pads without game audio\n{fc}");
                                    assert!(!fc.contains(":a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS[a"), "{ctx}: game audio segment filter\n{fc}");
                                }
                                if music && !use_game {
                                    assert_eq!(a, "[aout]", "{ctx}");
                                }
                                if music && use_game {
                                    assert_eq!(a, "[aout]", "{ctx}");
                                    assert!(fc.contains("amix=inputs=2"), "{ctx}");
                                }
                                if !music && !use_game {
                                    assert_eq!(a, "[asilent]", "{ctx}");
                                }
                                if use_game && n > 1 && transition.xfade_name().is_some() {
                                    assert!(fc.contains("acrossfade"), "{ctx}: expected audio crossfade\n{fc}");
                                }
                                combos += 1;
                            }
                        }
                    }
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(combos, 2 * 2 * 3 * 3 * 2 * 2);
    }
}
