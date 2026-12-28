use crate::config::{OutputPreset, TransitionPreset};
use crate::ffmpeg::{cmd_no_window, probe_video, EncoderKind};
use chrono::Local;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct ClipSegment {
    pub path: PathBuf,
    pub trim_start: f64,
    pub trim_end: f64,
}

#[derive(Debug, Clone)]
pub struct CompanionShortAiConfig {
    pub ollama_url: String,
    pub ollama_model: String,
    pub game: String,
    pub vibe: String,
}

pub const DEFAULT_KILL_WINDOW_SECS: f64 = 3.5;

#[derive(Debug, Clone)]
pub struct KillMontageConfig {
    pub beats_per_cut: u32,
    /// Optional pre-detected BPM from the UI; when None and music_path is set,
    /// run_stitch auto-detects BPM from music_path during prep.
    pub known_bpm: Option<f64>,
}

/// Compute the cut duration in seconds for a beat-synced kill montage segment.
/// Falls back to `DEFAULT_KILL_WINDOW_SECS` (3.5s) when no valid BPM is available.
pub fn compute_beat_window_secs(bpm: Option<f64>, beats_per_cut: u32) -> f64 {
    match bpm {
        Some(b) if b.is_finite() && (40.0..=240.0).contains(&b) => {
            let beats = beats_per_cut.clamp(1, 32) as f64;
            (beats * 60.0 / b).clamp(0.75, 20.0)
        }
        _ => DEFAULT_KILL_WINDOW_SECS,
    }
}

/// Compute the `(start, end)` trim window of length `window_secs` centered slightly
/// before `peak_sec` (~65% lead-in, ~35% aftermath so the kill/explosion lands near
/// the climax/beat drop), cleanly clamped to `[0.0, clip_dur]`.
pub fn climax_trim_window(peak_sec: f64, clip_dur: f64, window_secs: f64) -> (f64, f64) {
    if !clip_dur.is_finite() || clip_dur <= 0.0 {
        return (0.0, 0.0);
    }
    if !window_secs.is_finite() || window_secs <= 0.0 || clip_dur <= window_secs {
        return (0.0, clip_dur);
    }
    let peak = if peak_sec.is_finite() {
        peak_sec.clamp(0.0, clip_dur)
    } else {
        clip_dur * 0.65
    };
    let lead = window_secs * 0.65;
    let mut start = peak - lead;
    let mut end = start + window_secs;
    if start < 0.0 {
        start = 0.0;
        end = window_secs.min(clip_dur);
    } else if end > clip_dur {
        end = clip_dur;
        start = (clip_dur - window_secs).max(0.0);
    }
    (start, end)
}

/// Archive mode must never move or duplicate clips from `_used`.
pub fn effective_move_to_archive(in_archive_mode: bool, config_move_to_archive: bool) -> bool {
    if in_archive_mode {
        false
    } else {
        config_move_to_archive
    }
}

/// Fast single-peak kill/explosion locator for a clip.
/// Uses fast 8 kHz mono audio RMS + burst scoring when audio is present,
/// falling back to downsampled frame action scoring or 65% into the clip.
pub fn find_clip_peak_sec(ffmpeg: &Path, path: &Path, clip_dur: f64, has_audio: bool) -> f64 {
    if !clip_dur.is_finite() || clip_dur <= 0.5 {
        return (clip_dur.max(0.0)) * 0.5;
    }
    if has_audio {
        const SR: u32 = 8000;
        const BIN: f64 = 0.25;
        if let Ok(samples) = crate::ffmpeg::decode_audio_pcm_f32(ffmpeg, path, SR) {
            let rms = crate::shorts::rms_bins(&samples, SR, BIN);
            let max_rms = rms.iter().copied().fold(0.0f32, f32::max);
            if !rms.is_empty() && max_rms > 1e-4 {
                let bursts = crate::shorts::burst_scores(&rms);
                let mut best_i = 0usize;
                let mut best_s = -1.0f32;
                for i in 0..rms.len() {
                    let b = bursts.get(i).copied().unwrap_or(0.0);
                    let r = rms[i] / max_rms;
                    let score = 0.65 * b + 0.35 * r;
                    if score > best_s {
                        best_s = score;
                        best_i = i;
                    }
                }
                return ((best_i as f64 + 0.5) * BIN).clamp(0.0, clip_dur);
            }
        }
    }
    // Silent or audio-decode fallback: sample up to 8 tiny frames and score visual action.
    let n_samples = 8usize;
    let mut best_t = clip_dur * 0.65;
    let mut best_score = -1.0f32;
    for k in 0..n_samples {
        let t = clip_dur * (k as f64 + 0.5) / (n_samples as f64);
        if let Ok(png) = crate::ffmpeg::grab_frame_png(ffmpeg, path, t, Some(160)) {
            if let Ok(img) = image::load_from_memory(&png) {
                let s = crate::ollama::action_score(&img.to_rgba8());
                if s > best_score {
                    best_score = s;
                    best_t = t;
                }
            }
        }
    }
    best_t.clamp(0.0, clip_dur)
}

/// Loudness normalization (~-14 LUFS) + true-peak limiter applied to the final audio mix
/// when audio leveling is enabled.
pub const AUDIO_LEVELING_FILTER: &str =
    "loudnorm=I=-14:TP=-1.5:LRA=11,alimiter=limit=0.95:attack=5:release=50";

/// Check if an optional cancel flag has been triggered.
fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
}

/// Kill an FFmpeg process by PID (cross-platform) so Cancel takes effect immediately.
fn kill_ffmpeg_pid(pid: u32) {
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
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
}

#[derive(Debug, Clone)]
pub struct StitchJob {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub segments: Vec<ClipSegment>,
    pub clips_root: PathBuf,
    pub output_dir: PathBuf,
    pub archive_dir: PathBuf,
    pub output_preset: OutputPreset,
    pub crop_ultrawide_16_9: bool,
    pub encoder: EncoderKind,
    pub transition: TransitionPreset,
    pub transition_dur: f64,
    pub outro_secs: u32,
    pub mute_game_audio: bool,
    pub music_path: Option<PathBuf>,
    pub move_to_archive: bool,
    pub output_label: String,
    pub render_companion_short: bool,
    pub companion_short_max_secs: u32,
    pub companion_short_ai: Option<CompanionShortAiConfig>,
    pub kill_montage: Option<KillMontageConfig>,
    pub chapter_config: crate::chapters::ChapterConfig,
    /// Separate game-audio volume multiplier (0.0..=1.5, default 1.0).
    pub game_audio_volume: f32,
    /// Background music mix volume multiplier (0.0..=1.0, default 0.35).
    pub music_volume: f32,
    /// Optional -14 LUFS loudness normalization + true-peak limiter on the final mix.
    pub audio_normalize_enabled: bool,
    /// Optional cancel flag to abort rendering cleanly without archiving clips.
    pub cancel: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Clone)]
pub struct StitchResult {
    pub output_path: PathBuf,
    pub companion_short_path: Option<PathBuf>,
    pub archived_count: usize,
    pub archive_problems: Vec<String>,
    pub chapters_text: String,
}

fn even(n: u32) -> u32 {
    let e = n & !1;
    if e < 2 { 2 } else { e }
}

fn safe_filename(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "clips".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn archive_clips(
    paths: &[PathBuf],
    clips_root: &Path,
    archive_dir: &Path,
) -> (usize, Vec<String>) {
    let mut moved = 0usize;
    let mut problems = Vec::new();
    let root_canon = std::fs::canonicalize(clips_root).unwrap_or_else(|_| clips_root.to_path_buf());
    let arch_name = archive_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("_used")
        .to_ascii_lowercase();

    for src in paths {
        if !src.is_file() {
            problems.push(format!("{} (not found)", src.display()));
            continue;
        }
        let src_canon = std::fs::canonicalize(src).unwrap_or_else(|_| src.clone());
        let rel_parent = src_canon
            .parent()
            .and_then(|p| p.strip_prefix(&root_canon).ok())
            .map(|p| p.to_path_buf())
            .unwrap_or_default();

        if let Some(first) = rel_parent.components().next() {
            if first.as_os_str().to_string_lossy().to_ascii_lowercase() == arch_name {
                continue;
            }
        }

        let dest_dir = archive_dir.join(&rel_parent);
        if let Err(e) = std::fs::create_dir_all(&dest_dir) {
            problems.push(format!("{} ({e})", src.display()));
            continue;
        }

        let fname = src
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("clip.mp4");
        let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("clip");
        let ext = src.extension().and_then(|s| s.to_str()).unwrap_or("mp4");

        let mut dest = dest_dir.join(fname);
        let mut idx = 1usize;
        while dest.exists() {
            dest = dest_dir.join(format!("{stem}_{idx}.{ext}"));
            idx += 1;
        }

        match std::fs::rename(src, &dest) {
            Ok(_) => moved += 1,
            Err(_) => match std::fs::copy(src, &dest) {
                Ok(_) => {
                    let _ = std::fs::remove_file(src);
                    moved += 1;
                }
                Err(e) => problems.push(format!("{fname} ({e})")),
            },
        }
    }
    (moved, problems)
}


/// Choose a distinct, hook-first clip plan `Vec<(clip_index, duration_secs)>` for a
/// companion 9:16 Short capped at `max_secs`.
/// - When `ai_order` is provided (from Ollama), honors that priority order.
/// - Offline fallback reorders clips distinctly from the main video's `0..n` order,
///   leading with a punchy mid/short hook clip.
pub fn select_companion_short_plan(
    durations: &[f64],
    ai_order: Option<&[usize]>,
    max_secs: f64,
) -> Vec<(usize, f64)> {
    let n = durations.len();
    if n == 0 {
        return Vec::new();
    }
    let budget = max_secs.clamp(10.0, 180.0);

    let mut order: Vec<usize> = Vec::with_capacity(n);
    if let Some(ai) = ai_order {
        for &idx in ai {
            if idx < n && !order.contains(&idx) {
                order.push(idx);
            }
        }
        for i in 0..n {
            if !order.contains(&i) {
                order.push(i);
            }
        }
    } else if n == 1 {
        order.push(0);
    } else {
        // Offline hook-first order: prefer a punchy non-first clip (5..25s) as the opener,
        // then interleave remaining clips in reverse/rotated order so it feels distinct from 0..n.
        let hook_idx = (1..n)
            .min_by(|&a, &b| {
                let da = (durations[a] - 12.0).abs();
                let db = (durations[b] - 12.0).abs();
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(n - 1);
        order.push(hook_idx);
        for i in (0..n).rev() {
            if i != hook_idx {
                order.push(i);
            }
        }
    }

    let mut plan: Vec<(usize, f64)> = Vec::new();
    let mut used = 0.0f64;
    for idx in order {
        let d = durations[idx].max(0.5);
        let rem = budget - used;
        if rem <= 0.1 {
            break;
        }
        if plan.is_empty() {
            let take = d.min(budget);
            plan.push((idx, take));
            used += take;
        } else if d <= rem {
            plan.push((idx, d));
            used += d;
        } else if rem >= 3.0 {
            plan.push((idx, rem));
            used += rem;
            break;
        }
    }
    plan
}

/// Build the 1080x1920 9:16 FFmpeg filter_complex for rendering a companion Short
/// directly from raw source clips with clean game audio + shared background music.
/// `clip_specs` is `(width, height, has_audio, duration_secs)` per selected clip.
pub fn build_companion_short_filter(
    clip_specs: &[(u32, u32, bool, f64)],
    fps: u32,
    transition: TransitionPreset,
    transition_dur: f64,
    keep_game_audio: bool,
    music_input_idx: Option<usize>,
) -> (String, String, Option<String>, f64) {
    build_companion_short_filter_ext(
        clip_specs,
        fps,
        transition,
        transition_dur,
        keep_game_audio,
        1.0,
        music_input_idx,
        if keep_game_audio { 0.35 } else { 0.85 },
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_companion_short_filter_ext(
    clip_specs: &[(u32, u32, bool, f64)],
    fps: u32,
    transition: TransitionPreset,
    transition_dur: f64,
    keep_game_audio: bool,
    game_audio_volume: f32,
    music_input_idx: Option<usize>,
    music_volume: f32,
    audio_normalize: bool,
) -> (String, String, Option<String>, f64) {
    let n = clip_specs.len();
    let mut fc = String::new();

    for (i, &(_w, _h, has_audio, dur)) in clip_specs.iter().enumerate() {
        fc.push_str(&format!(
            "[{i}:v:0]scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920,setsar=1,setpts=PTS-STARTPTS,fps={fps},format=yuv420p[sv{i}];\n"
        ));
        if keep_game_audio {
            if has_audio {
                fc.push_str(&format!(
                    "[{i}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS[sa{i}];\n"
                ));
            } else {
                fc.push_str(&format!(
                    "anullsrc=r=48000:cl=stereo,atrim=0:{dur:.3},asetpts=PTS-STARTPTS[sa{i}];\n"
                ));
            }
        }
    }

    let (cur_v, cur_a, timeline_dur) = if n == 1 {
        (
            "[sv0]".to_string(),
            if keep_game_audio { Some("[sa0]".to_string()) } else { None },
            clip_specs[0].3,
        )
    } else if let Some(xfade_name) = transition.xfade_name() {
        let mut prev_v = "[sv0]".to_string();
        let mut prev_a = "[sa0]".to_string();
        let mut acc_dur = clip_specs[0].3;

        for i in 1..n {
            let next_dur = clip_specs[i].3;
            let d = transition_dur
                .clamp(0.15, 1.0)
                .min(acc_dur * 0.4)
                .min(next_dur * 0.4)
                .max(0.1);
            let offset = (acc_dur - d).max(0.05);
            let out_v = format!("[sxv{i}]");
            fc.push_str(&format!(
                "{prev_v}[sv{i}]xfade=transition={xfade_name}:duration={d:.3}:offset={offset:.3}{out_v};\n"
            ));
            prev_v = out_v;
            if keep_game_audio {
                let out_a = format!("[sxa{i}]");
                fc.push_str(&format!(
                    "{prev_a}[sa{i}]acrossfade=d={d:.3}:c1=tri:c2=tri{out_a};\n"
                ));
                prev_a = out_a;
            }
            acc_dur = offset + next_dur;
        }
        (
            prev_v,
            if keep_game_audio { Some(prev_a) } else { None },
            acc_dur,
        )
    } else {
        let mut concat_inputs = String::new();
        for i in 0..n {
            concat_inputs.push_str(&format!("[sv{i}]"));
            if keep_game_audio {
                concat_inputs.push_str(&format!("[sa{i}]"));
            }
        }
        if keep_game_audio {
            fc.push_str(&format!("{concat_inputs}concat=n={n}:v=1:a=1[scv][sca];\n"));
        } else {
            fc.push_str(&format!("{concat_inputs}concat=n={n}:v=1:a=0[scv];\n"));
        }
        let sum_dur: f64 = clip_specs.iter().map(|x| x.3).sum();
        (
            "[scv]".to_string(),
            if keep_game_audio { Some("[sca]".to_string()) } else { None },
            sum_dur,
        )
    };

    let game_a = if let Some(ref ga) = cur_a {
        let gvol = game_audio_volume.clamp(0.0, 1.5);
        if (gvol - 1.0).abs() > 0.01 {
            fc.push_str(&format!("{ga}volume={gvol:.2}[sga_vol];\n"));
            Some("[sga_vol]".to_string())
        } else {
            Some(ga.clone())
        }
    } else {
        None
    };

    let mixed_a = if let Some(midx) = music_input_idx {
        let fade_dur = 1.8f64.min(timeline_dur * 0.25);
        let fade_st = (timeline_dur - fade_dur).max(0.0);
        let vol = music_volume.clamp(0.0, 1.0);
        fc.push_str(&format!(
            "[{midx}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,atrim=0:{timeline_dur:.3},asetpts=PTS-STARTPTS,volume={vol:.2},afade=t=out:st={fade_st:.3}:d={fade_dur:.3}[smus];\n"
        ));
        if let Some(ref ga) = game_a {
            fc.push_str(&format!(
                "{ga}[smus]amix=inputs=2:duration=first:dropout_transition=2:normalize=0[samix];\n"
            ));
            Some("[samix]".to_string())
        } else {
            Some("[smus]".to_string())
        }
    } else {
        game_a
    };

    let final_a = if let Some(ref ma) = mixed_a {
        if audio_normalize {
            fc.push_str(&format!("{ma}{AUDIO_LEVELING_FILTER}[saout];\n"));
            Some("[saout]".to_string())
        } else {
            if ma == "[samix]" {
                fc.push_str("[samix]anull[saout];\n");
                Some("[saout]".to_string())
            } else {
                Some(ma.clone())
            }
        }
    } else {
        None
    };

    let fc_clean = fc.trim_end().trim_end_matches(';').to_string();
    (fc_clean, cur_v, final_a, timeline_dur)
}

pub fn run_stitch<F>(job: &StitchJob, mut on_progress: F) -> Result<StitchResult, String>
where
    F: FnMut(f32, &str),
{
    if job.segments.is_empty() {
        return Err("No clips selected to stitch.".to_string());
    }
    std::fs::create_dir_all(&job.output_dir)
        .map_err(|e| format!("Could not create output folder: {e}"))?;

    on_progress(0.02, "Probing clips...");
    let mut infos = Vec::with_capacity(job.segments.len());
    for seg in &job.segments {
        let info = probe_video(&job.ffprobe, &seg.path)?;
        let start = seg.trim_start.max(0.0).min((info.duration - 0.1).max(0.0));
        let end = if seg.trim_end > start + 0.1 {
            seg.trim_end.min(info.duration)
        } else {
            info.duration
        };
        let dur = (end - start).max(0.2);
        infos.push((seg.path.clone(), info, start, dur));
    }

    let mut prep_base_pct: f32 = 0.04;
    if let Some(ref km) = job.kill_montage {
        let mut bpm = km
            .known_bpm
            .filter(|b| b.is_finite() && (40.0..=240.0).contains(b));
        if bpm.is_none() {
            if let Some(ref mp) = job.music_path {
                if mp.is_file() {
                    on_progress(0.03, "Detecting music BPM for beat sync...");
                    bpm = crate::audio::analyze_music_file(&job.ffmpeg, mp)
                        .ok()
                        .map(|a| a.bpm)
                        .filter(|b| b.is_finite() && (40.0..=240.0).contains(b));
                }
            }
        }
        let beat_win = compute_beat_window_secs(bpm, km.beats_per_cut);
        let total = infos.len().max(1);
        for (idx, (path, info, start, dur)) in infos.iter_mut().enumerate() {
            let pct = 0.04 + 0.10 * ((idx + 1) as f32 / total as f32);
            on_progress(
                pct,
                &format!("Scanning peak kill moments ({}/{})...", idx + 1, total),
            );
            let peak = find_clip_peak_sec(&job.ffmpeg, path, info.duration, info.has_audio);
            let (ws, we) = climax_trim_window(peak, info.duration, beat_win);
            *start = ws;
            *dur = (we - ws).max(0.2);
        }
        if let Some(b) = bpm {
            on_progress(
                0.15,
                &format!("Syncing cuts to {:.0} BPM ({:.2}s per kill)...", b, beat_win),
            );
        } else {
            on_progress(
                0.15,
                &format!("Syncing cuts ({:.2}s per kill)...", beat_win),
            );
        }
        prep_base_pct = 0.16;
    }

    let effective_transition = if job.kill_montage.is_some() {
        TransitionPreset::InstantCut
    } else {
        job.transition
    };

    let first_info = &infos[0].1;
    let fps = first_info.fps.round().clamp(24.0, 60.0) as u32;
    let (out_w, out_h) = match job.output_preset {
        OutputPreset::YouTube4K => (3840, 2160),
        OutputPreset::YouTube1080p => (1920, 1080),
        OutputPreset::Original => {
            let w = if first_info.width > 0 { first_info.width } else { 1920 };
            let h = if first_info.height > 0 { first_info.height } else { 1080 };
            if job.crop_ultrawide_16_9 && w * 9 > h * 16 {
                (even(((h as f64) * 16.0 / 9.0).round() as u32), even(h))
            } else {
                (even(w), even(h))
            }
        }
    };

    let n = infos.len();
    let has_music = job.music_path.as_ref().map(|p| p.is_file()).unwrap_or(false);
    let keep_game_audio = !job.mute_game_audio;
    let want_audio_stream = keep_game_audio || has_music;

    let mut fc = String::new();
    let mut cmd = cmd_no_window(&job.ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-y", "-v", "error", "-progress", "pipe:1"]);

    for (path, _info, start, dur) in &infos {
        cmd.args([
            "-ss",
            &format!("{start:.3}"),
            "-t",
            &format!("{dur:.3}"),
            "-i",
        ])
        .arg(path);
    }

    let music_input_idx = if has_music {
        let mp = job.music_path.as_ref().unwrap();
        cmd.args(["-stream_loop", "-1", "-i"]).arg(mp);
        Some(n)
    } else {
        None
    };

    // Per-clip video & audio normalization
    for (i, (_path, info, _start, dur)) in infos.iter().enumerate() {
        let mut vchain = Vec::new();
        if job.crop_ultrawide_16_9 && info.width > 0 && info.height > 0 && info.width * 9 > info.height * 16 {
            vchain.push("crop=ih*16/9:ih".to_string());
        }
        vchain.push(format!(
            "scale={out_w}:{out_h}:force_original_aspect_ratio=decrease,pad={out_w}:{out_h}:(ow-iw)/2:(oh-ih)/2,setsar=1,setpts=PTS-STARTPTS,fps={fps},format=yuv420p"
        ));
        fc.push_str(&format!("[{i}:v:0]{}[v{i}];\n", vchain.join(",")));

        if keep_game_audio {
            if info.has_audio {
                fc.push_str(&format!(
                    "[{i}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS[a{i}];\n"
                ));
            } else {
                fc.push_str(&format!(
                    "anullsrc=r=48000:cl=stereo,atrim=0:{dur:.3},asetpts=PTS-STARTPTS[a{i}];\n"
                ));
            }
        }
    }

    // Chain clips via InstantCut (concat) or xfade + acrossfade
    let (mut cur_v, mut cur_a, mut timeline_dur) = if n == 1 {
        (
            "[v0]".to_string(),
            if keep_game_audio { Some("[a0]".to_string()) } else { None },
            infos[0].3,
        )
    } else if let Some(xfade_name) = effective_transition.xfade_name() {
        let mut prev_v = "[v0]".to_string();
        let mut prev_a = "[a0]".to_string();
        let mut acc_dur = infos[0].3;

        for i in 1..n {
            let next_dur = infos[i].3;
            let d = job
                .transition_dur
                .clamp(0.15, 1.5)
                .min(acc_dur * 0.45)
                .min(next_dur * 0.45)
                .max(0.1);
            let offset = (acc_dur - d).max(0.05);
            let out_v = format!("[xv{i}]");
            fc.push_str(&format!(
                "{prev_v}[v{i}]xfade=transition={xfade_name}:duration={d:.3}:offset={offset:.3}{out_v};\n"
            ));
            prev_v = out_v;

            if keep_game_audio {
                let out_a = format!("[xa{i}]");
                fc.push_str(&format!(
                    "{prev_a}[a{i}]acrossfade=d={d:.3}:c1=tri:c2=tri{out_a};\n"
                ));
                prev_a = out_a;
            }
            acc_dur = offset + next_dur;
        }
        (
            prev_v,
            if keep_game_audio { Some(prev_a) } else { None },
            acc_dur,
        )
    } else {
        // Instant Cut -> concat
        let mut concat_inputs = String::new();
        for i in 0..n {
            concat_inputs.push_str(&format!("[v{i}]"));
            if keep_game_audio {
                concat_inputs.push_str(&format!("[a{i}]"));
            }
        }
        if keep_game_audio {
            fc.push_str(&format!(
                "{concat_inputs}concat=n={n}:v=1:a=1[cv][ca];\n"
            ));
        } else {
            fc.push_str(&format!("{concat_inputs}concat=n={n}:v=1:a=0[cv];\n"));
        }
        let sum_dur: f64 = infos.iter().map(|x| x.3).sum();
        (
            "[cv]".to_string(),
            if keep_game_audio { Some("[ca]".to_string()) } else { None },
            sum_dur,
        )
    };

    // Optional black screen outro
    if job.outro_secs > 0 {
        let outro_d = job.outro_secs as f64;
        fc.push_str(&format!(
            "color=c=black:s={out_w}x{out_h}:r={fps}:d={outro_d:.3},setsar=1,setpts=PTS-STARTPTS,fps={fps},format=yuv420p[ov];\n"
        ));
        if let Some(ref ca) = cur_a {
            fc.push_str(&format!(
                "anullsrc=r=48000:cl=stereo,atrim=0:{outro_d:.3},asetpts=PTS-STARTPTS[oa];\n"
            ));
            fc.push_str(&format!(
                "{cur_v}{ca}[ov][oa]concat=n=2:v=1:a=1[vout][agame];\n"
            ));
            cur_v = "[vout]".to_string();
            cur_a = Some("[agame]".to_string());
        } else {
            fc.push_str(&format!("{cur_v}[ov]concat=n=2:v=1:a=0[vout];\n"));
            cur_v = "[vout]".to_string();
        }
        timeline_dur += outro_d;
    }

    // Apply separate game-audio volume multiplier
    let game_a = if let Some(ref ga) = cur_a {
        let gvol = job.game_audio_volume.clamp(0.0, 1.5);
        if (gvol - 1.0).abs() > 0.01 {
            fc.push_str(&format!("{ga}volume={gvol:.2}[ga_vol];\n"));
            Some("[ga_vol]".to_string())
        } else {
            Some(ga.clone())
        }
    } else {
        None
    };

    // Optional background music
    let mixed_a = if let Some(midx) = music_input_idx {
        let fade_dur = 2.0f64.min(timeline_dur * 0.25);
        let fade_st = (timeline_dur - fade_dur).max(0.0);
        let vol = job.music_volume.clamp(0.0, 1.0);
        fc.push_str(&format!(
            "[{midx}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,atrim=0:{timeline_dur:.3},asetpts=PTS-STARTPTS,volume={vol:.2},afade=t=out:st={fade_st:.3}:d={fade_dur:.3}[mus];\n"
        ));
        if let Some(ref ga) = game_a {
            fc.push_str(&format!(
                "{ga}[mus]amix=inputs=2:duration=first:dropout_transition=2:normalize=0[aout];\n"
            ));
            Some("[aout]".to_string())
        } else {
            Some("[mus]".to_string())
        }
    } else {
        game_a
    };

    // Optional loudness normalization (~-14 LUFS) + true-peak limiter on the final mix
    let final_a = if let Some(ref ma) = mixed_a {
        if job.audio_normalize_enabled {
            fc.push_str(&format!("{ma}{AUDIO_LEVELING_FILTER}[alev];\n"));
            Some("[alev]".to_string())
        } else {
            Some(ma.clone())
        }
    } else {
        None
    };

    // Strip trailing semicolon/newline from filter_complex
    let fc_clean = fc.trim_end().trim_end_matches(';').to_string();

    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let base_name = safe_filename(&job.output_label);
    let mut out_path = job.output_dir.join(format!("{base_name}_{stamp}.mp4"));
    let mut clash = 1usize;
    while out_path.exists() {
        out_path = job
            .output_dir
            .join(format!("{base_name}_{stamp}_{clash}.mp4"));
        clash += 1;
    }

    // FFmpeg 9.0+ removed -filter_complex_script in favor of -/filter_complex.
    // Pass -filter_complex inline when it fits comfortably within Windows' 32 KB
    // CreateProcess limit, and fall back to a script file with -/filter_complex
    // (FFmpeg 7+) or -filter_complex_script (legacy FFmpeg) for huge graphs.
    let script_path: Option<PathBuf> = if fc_clean.len() <= 20_000 {
        cmd.arg("-filter_complex").arg(&fc_clean);
        None
    } else {
        let sp = std::env::temp_dir().join(format!(
            "clipfarm_fc_{}_{}.txt",
            std::process::id(),
            stamp
        ));
        std::fs::write(&sp, &fc_clean)
            .map_err(|e| format!("Failed to write filter script: {e}"))?;
        let use_slash = cmd_no_window(&job.ffmpeg)
            .args(["-hide_banner", "-h", "long"])
            .output()
            .ok()
            .map(|o| {
                let out = String::from_utf8_lossy(&o.stdout);
                out.contains("-/filter_complex") || !out.contains("-filter_complex_script")
            })
            .unwrap_or(true);
        cmd.arg(if use_slash { "-/filter_complex" } else { "-filter_complex_script" })
            .arg(&sp);
        Some(sp)
    };
    cmd.args(["-map", &cur_v]);
    if let Some(ref fa) = final_a {
        cmd.args(["-map", fa]);
    }
    cmd.args(job.encoder.ffmpeg_args());
    cmd.args(["-pix_fmt", "yuv420p"]);
    if want_audio_stream && final_a.is_some() {
        cmd.args(["-c:a", "aac", "-b:a", "192k"]);
    } else {
        cmd.arg("-an");
    }
    cmd.args(["-movflags", "+faststart"]).arg(&out_path);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let main_max_pct: f32 = if job.render_companion_short { 0.55 } else { 0.98 };
    let main_prefix = if job.kill_montage.is_some() {
        "Rendering Beat-Synced Kill Montage"
    } else if job.render_companion_short {
        "Rendering main video"
    } else {
        "Encoding"
    };
    on_progress(
        prep_base_pct,
        &format!(
            "{main_prefix}: {} clip(s) with {} ({out_w}x{out_h})...",
            n,
            job.encoder.display_label()
        ),
    );

    if is_cancelled(job.cancel.as_ref()) {
        if let Some(ref sp) = script_path { let _ = std::fs::remove_file(sp); }
        return Err("Render cancelled by user.".to_string());
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start ffmpeg: {e}"))?;

    // Background cancel watchdog so Cancel kills FFmpeg immediately without waiting for progress output
    let main_done = Arc::new(AtomicBool::new(false));
    if let Some(ref cancel_flag) = job.cancel {
        let cf = Arc::clone(cancel_flag);
        let done = Arc::clone(&main_done);
        let pid = child.id();
        std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                if cf.load(Ordering::Relaxed) {
                    kill_ffmpeg_pid(pid);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
        });
    }

    let stderr_handle = child.stderr.take().map(|err_pipe| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let mut r = BufReader::new(err_pipe);
            let _ = std::io::Read::read_to_string(&mut r, &mut s);
            s
        })
    });

    if let Some(stdout_pipe) = child.stdout.take() {
        let reader = BufReader::new(stdout_pipe);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(val) = line.strip_prefix("out_time_us=") {
                if let Ok(us) = val.trim().parse::<f64>() {
                    let secs = us / 1_000_000.0;
                    let raw_pct = if timeline_dur > 0.1 {
                        (secs / timeline_dur).clamp(0.0, 0.99) as f32
                    } else {
                        0.5
                    };
                    let mapped_pct = (prep_base_pct + raw_pct * (main_max_pct - prep_base_pct)).clamp(prep_base_pct, main_max_pct);
                    on_progress(
                        mapped_pct,
                        &format!(
                            "{main_prefix}... {:.0}% ({:.0}s / {:.0}s)",
                            raw_pct * 100.0,
                            secs.min(timeline_dur),
                            timeline_dur
                        ),
                    );
                }
            }
        }
    }

    let status = child
        .wait()
        .map_err(|e| format!("Failed waiting for ffmpeg: {e}"))?;
    main_done.store(true, Ordering::Relaxed);
    if let Some(ref sp) = script_path { let _ = std::fs::remove_file(sp); }
    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if is_cancelled(job.cancel.as_ref()) {
        let _ = std::fs::remove_file(&out_path);
        return Err("Render cancelled by user.".to_string());
    }

    if !status.success() {
        let _ = std::fs::remove_file(&out_path);
        let tail: String = stderr_text.chars().take(1500).collect();
        return Err(format!("FFmpeg failed (exit {:?}):\n{tail}", status.code()));
    }

    // Optional Phase 2: Render companion 9:16 Short directly from raw source clips
    // (before archiving clips!) sharing the exact same music track with distinct hook-first ordering.
    let mut companion_short_path: Option<PathBuf> = None;
    if job.render_companion_short {
        let max_s = (job.companion_short_max_secs.clamp(15, 180)) as f64;
        let durations: Vec<f64> = infos.iter().map(|x| x.3).collect();

        let ai_order: Option<Vec<usize>> = if infos.len() >= 2 {
            if let Some(ref ai) = job.companion_short_ai {
                on_progress(0.56, "AI picking companion Short order...");
                let clip_tuples: Vec<(PathBuf, Option<f64>, Option<(f64, f64)>)> = infos
                    .iter()
                    .map(|(p, info, st, dur)| (p.clone(), Some(info.duration), Some((*st, *st + *dur))))
                    .collect();
                crate::ollama::order_companion_short_clips(
                    &job.ffmpeg,
                    Some(&job.ffprobe),
                    &clip_tuples,
                    max_s,
                    &ai.ollama_url,
                    &ai.ollama_model,
                    None,
                    &ai.game,
                    &ai.vibe,
                )
                .ok()
                .map(|o| o.order)
            } else {
                None
            }
        } else {
            None
        };

        let plan = select_companion_short_plan(&durations, ai_order.as_deref(), max_s);
        if !plan.is_empty() {
            on_progress(0.60, "Rendering companion Short (9:16)...");
            let mut scmd = cmd_no_window(&job.ffmpeg);
            scmd.args(["-hide_banner", "-nostdin", "-y", "-v", "error", "-progress", "pipe:1"]);

            let mut specs = Vec::with_capacity(plan.len());
            for &(idx, seg_dur) in &plan {
                let (ref path, ref info, start, _orig_dur) = infos[idx];
                scmd.args([
                    "-ss",
                    &format!("{start:.3}"),
                    "-t",
                    &format!("{seg_dur:.3}"),
                    "-i",
                ])
                .arg(path);
                specs.push((info.width, info.height, info.has_audio, seg_dur));
            }

            let s_music_idx = if has_music {
                let mp = job.music_path.as_ref().unwrap();
                scmd.args(["-stream_loop", "-1", "-i"]).arg(mp);
                Some(plan.len())
            } else {
                None
            };

            let (sfc, s_cur_v, s_final_a, s_dur) = build_companion_short_filter_ext(
                &specs,
                fps,
                job.transition,
                job.transition_dur,
                keep_game_audio,
                job.game_audio_volume,
                s_music_idx,
                job.music_volume,
                job.audio_normalize_enabled,
            );

            let main_stem = out_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("video");
            let short_out = job.output_dir.join(format!("{main_stem}_short.mp4"));

            let s_script_path: Option<PathBuf> = if sfc.len() <= 20_000 {
                scmd.arg("-filter_complex").arg(&sfc);
                None
            } else {
                let sp = std::env::temp_dir().join(format!(
                    "clipfarm_sfc_{}_{}.txt",
                    std::process::id(),
                    stamp
                ));
                std::fs::write(&sp, &sfc)
                    .map_err(|e| format!("Failed to write short filter script: {e}"))?;
                scmd.arg("-/filter_complex").arg(&sp);
                Some(sp)
            };

            scmd.args(["-map", &s_cur_v]);
            if let Some(ref fa) = s_final_a {
                scmd.args(["-map", fa]);
            }
            scmd.args(job.encoder.ffmpeg_args());
            scmd.args(["-pix_fmt", "yuv420p"]);
            if want_audio_stream && s_final_a.is_some() {
                scmd.args(["-c:a", "aac", "-b:a", "192k"]);
            } else {
                scmd.arg("-an");
            }
            scmd.args(["-movflags", "+faststart"]).arg(&short_out);
            scmd.stdout(Stdio::piped()).stderr(Stdio::piped());

            if is_cancelled(job.cancel.as_ref()) {
                if let Some(ref sp) = s_script_path { let _ = std::fs::remove_file(sp); }
                let _ = std::fs::remove_file(&out_path);
                return Err("Render cancelled by user.".to_string());
            }

            let mut schild = scmd
                .spawn()
                .map_err(|e| format!("Could not start ffmpeg for companion Short: {e}"))?;

            let short_done = Arc::new(AtomicBool::new(false));
            if let Some(ref cancel_flag) = job.cancel {
                let cf = Arc::clone(cancel_flag);
                let done = Arc::clone(&short_done);
                let pid = schild.id();
                std::thread::spawn(move || {
                    while !done.load(Ordering::Relaxed) {
                        if cf.load(Ordering::Relaxed) {
                            kill_ffmpeg_pid(pid);
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(80));
                    }
                });
            }
            let s_err_handle = schild.stderr.take().map(|err_pipe| {
                std::thread::spawn(move || {
                    let mut s = String::new();
                    let mut r = BufReader::new(err_pipe);
                    let _ = std::io::Read::read_to_string(&mut r, &mut s);
                    s
                })
            });

            if let Some(stdout_pipe) = schild.stdout.take() {
                let reader = BufReader::new(stdout_pipe);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(val) = line.strip_prefix("out_time_us=") {
                        if let Ok(us) = val.trim().parse::<f64>() {
                            let secs = us / 1_000_000.0;
                            let raw_pct = if s_dur > 0.1 {
                                (secs / s_dur).clamp(0.0, 0.99) as f32
                            } else {
                                0.5
                            };
                            let mapped = (0.60 + raw_pct * 0.37).clamp(0.60, 0.97);
                            on_progress(
                                mapped,
                                &format!(
                                    "Rendering companion Short (9:16)... {:.0}% ({:.0}s / {:.0}s)",
                                    raw_pct * 100.0,
                                    secs.min(s_dur),
                                    s_dur
                                ),
                            );
                        }
                    }
                }
            }

            let s_status = schild
                .wait()
                .map_err(|e| format!("Failed waiting for companion Short ffmpeg: {e}"))?;
            short_done.store(true, Ordering::Relaxed);
            if let Some(ref sp) = s_script_path {
                let _ = std::fs::remove_file(sp);
            }
            let s_stderr = s_err_handle
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            if is_cancelled(job.cancel.as_ref()) {
                let _ = std::fs::remove_file(&short_out);
                let _ = std::fs::remove_file(&out_path);
                return Err("Render cancelled by user.".to_string());
            }
            if s_status.success() && short_out.is_file() {
                let _ = crate::pairing::save_pair_sidecar(&out_path, &short_out);
                companion_short_path = Some(short_out);
            } else {
                let _ = std::fs::remove_file(&short_out);
                let tail: String = s_stderr.chars().take(800).collect();
                return Err(format!(
                    "Main video succeeded, but companion Short failed (exit {:?}):\n{tail}",
                    s_status.code()
                ));
            }
        }
    }

    let (archived_count, archive_problems) = if job.move_to_archive {
        on_progress(0.98, "Moving used clips to archive...");
        let used_paths: Vec<PathBuf> = job.segments.iter().map(|s| s.path.clone()).collect();
        archive_clips(&used_paths, &job.clips_root, &job.archive_dir)
    } else {
        (0, Vec::new())
    };

    // Compute exact YouTube chapter timestamps and save a .chapters.txt sidecar beside the output.
    let chapter_clips: Vec<(PathBuf, f64)> = infos
        .iter()
        .map(|(p, _info, _start, dur)| (p.clone(), *dur))
        .collect();
    let use_xfade = effective_transition.xfade_name().is_some();
    let (chapter_entries, chapters_total_dur) = crate::chapters::compute_chapter_timestamps(
        &chapter_clips,
        use_xfade,
        job.transition_dur,
        &job.chapter_config,
    );
    let chapters_text = crate::chapters::format_chapters_text(&chapter_entries, chapters_total_dur);
    if !chapters_text.is_empty() {
        let _ = crate::chapters::save_chapters_sidecar(&out_path, &chapters_text);
    }

    on_progress(1.0, "Done!");
    Ok(StitchResult {
        output_path: out_path,
        companion_short_path,
        archived_count,
        archive_problems,
        chapters_text,
    })
}
