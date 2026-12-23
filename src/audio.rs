use crate::ffmpeg::decode_audio_pcm_f32;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct BeatAnalysis {
    pub bpm: f64,
    pub beats: Vec<f64>,
    pub duration: f64,
}

/// Detect quiet lead-in and quiet tail in mono f32 PCM samples.
/// Returns (start_secs, end_secs) clamped to [0.0, total_dur].
pub fn detect_trim_range(
    samples: &[f32],
    sample_rate: u32,
    total_dur: f64,
    pad_secs: f64,
    min_keep_secs: f64,
) -> (f64, f64) {
    if samples.is_empty() || sample_rate == 0 || total_dur <= min_keep_secs {
        return (0.0, total_dur.max(0.0));
    }

    let win = ((sample_rate as f64) * 0.05).round().max(1.0) as usize;
    let num_windows = samples.len() / win;
    if num_windows < 4 {
        return (0.0, total_dur);
    }

    let mut rms: Vec<f64> = Vec::with_capacity(num_windows);
    for w in 0..num_windows {
        let slice = &samples[w * win..(w + 1) * win];
        let sum_sq: f64 = slice.iter().map(|&x| (x as f64) * (x as f64)).sum();
        rms.push((sum_sq / slice.len() as f64).sqrt());
    }

    let mut sorted = rms.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p15 = sorted[(sorted.len() * 15) / 100];
    let p95 = sorted[(sorted.len() * 95) / 100];

    if p95 < 0.005 {
        return (0.0, total_dur);
    }

    let threshold = (p15 * 2.5).max(p95 * 0.14).max(0.008);
    let win_dur = win as f64 / sample_rate as f64;

    let first_active = (0..num_windows.saturating_sub(1))
        .find(|&i| rms[i] >= threshold && rms[i + 1] >= threshold)
        .unwrap_or(0);

    let last_active = (1..num_windows)
        .rev()
        .find(|&i| rms[i] >= threshold && rms[i - 1] >= threshold)
        .unwrap_or(num_windows - 1);

    if last_active <= first_active {
        return (0.0, total_dur);
    }

    let mut start = (first_active as f64 * win_dur - pad_secs).max(0.0);
    let mut end = ((last_active + 1) as f64 * win_dur + pad_secs).min(total_dur);

    if end - start < min_keep_secs {
        let mid = 0.5 * (start + end);
        start = (mid - 0.5 * min_keep_secs).max(0.0);
        end = (start + min_keep_secs).min(total_dur);
        if end - start < min_keep_secs {
            start = (end - min_keep_secs).max(0.0);
        }
    }

    (start, end)
}

pub fn analyze_clip_trim(
    ffmpeg: &Path,
    path: &Path,
    total_dur: f64,
    pad_secs: f64,
    min_keep_secs: f64,
) -> Result<(f64, f64), String> {
    let sr = 8000;
    let samples = decode_audio_pcm_f32(ffmpeg, path, sr)?;
    Ok(detect_trim_range(
        &samples,
        sr,
        total_dur,
        pad_secs,
        min_keep_secs,
    ))
}

/// Pure-Rust BPM & beat timestamp detector on mono f32 PCM samples (recommended 22050 Hz).
pub fn detect_beats(samples: &[f32], sample_rate: u32) -> BeatAnalysis {
    let duration = if sample_rate > 0 {
        samples.len() as f64 / sample_rate as f64
    } else {
        0.0
    };
    if samples.len() < sample_rate as usize || sample_rate == 0 {
        return BeatAnalysis {
            bpm: 120.0,
            beats: Vec::new(),
            duration,
        };
    }

    let dt = 1.0 / sample_rate as f64;
    let rc = 1.0 / (2.0 * std::f64::consts::PI * 200.0);
    let alpha = (dt / (rc + dt)) as f32;

    let mut low = Vec::with_capacity(samples.len());
    let mut y = 0.0f32;
    for &x in samples {
        y += alpha * (x - y);
        low.push(y);
    }

    let hop = 256usize;
    let frame = 1024usize;
    if samples.len() <= frame {
        return BeatAnalysis {
            bpm: 120.0,
            beats: Vec::new(),
            duration,
        };
    }

    let num_frames = (samples.len() - frame) / hop;
    let frame_rate = sample_rate as f64 / hop as f64;

    let mut full_e = Vec::with_capacity(num_frames);
    let mut low_e = Vec::with_capacity(num_frames);
    for f in 0..num_frames {
        let start = f * hop;
        let mut sf = 0.0f64;
        let mut sl = 0.0f64;
        for i in start..start + frame {
            let a = samples[i] as f64;
            let b = low[i] as f64;
            sf += a * a;
            sl += b * b;
        }
        full_e.push((sf / frame as f64).sqrt());
        low_e.push((sl / frame as f64).sqrt());
    }

    let mut onset = vec![0.0f64; num_frames];
    for i in 1..num_frames {
        let df = (full_e[i] - full_e[i - 1]).max(0.0);
        let dl = (low_e[i] - low_e[i - 1]).max(0.0);
        onset[i] = df + 1.5 * dl;
    }

    let ma_half = ((frame_rate * 0.18).round() as usize).max(2);
    let mut env = vec![0.0f64; num_frames];
    let mut max_v = 1e-9f64;
    for i in 0..num_frames {
        let lo = i.saturating_sub(ma_half);
        let hi = (i + ma_half + 1).min(num_frames);
        let avg = onset[lo..hi].iter().sum::<f64>() / (hi - lo) as f64;
        let v = (onset[i] - avg).max(0.0);
        env[i] = v;
        if v > max_v {
            max_v = v;
        }
    }
    for v in &mut env {
        *v /= max_v;
    }

    let min_lag = ((frame_rate * 60.0) / 175.0).floor().max(4.0) as usize;
    let max_lag = ((frame_rate * 60.0) / 75.0).ceil().min((num_frames / 2) as f64) as usize;
    if max_lag <= min_lag + 2 {
        return BeatAnalysis {
            bpm: 120.0,
            beats: Vec::new(),
            duration,
        };
    }

    let ac_len = num_frames.min((frame_rate * 60.0) as usize);
    let mut ac = vec![0.0f64; max_lag + 2];
    let mut best_lag = min_lag;
    let mut best_score = -1.0f64;

    for lag in min_lag..=max_lag {
        let mut sum = 0.0f64;
        let n = ac_len - lag;
        for i in 0..n {
            sum += env[i] * env[i + lag];
        }
        let cand_bpm = 60.0 * frame_rate / lag as f64;
        let log_dist = (cand_bpm / 120.0).ln();
        let prior = (-0.5 * (log_dist / 0.45).powi(2)).exp();
        let score = (sum / n.max(1) as f64) * (0.7 + 0.3 * prior);
        ac[lag] = score;
        if score > best_score {
            best_score = score;
            best_lag = lag;
        }
    }

    let refined_lag = if best_lag > min_lag && best_lag < max_lag {
        let y0 = ac[best_lag - 1];
        let y1 = ac[best_lag];
        let y2 = ac[best_lag + 1];
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-12 {
            best_lag as f64 + 0.5 * (y0 - y2) / denom
        } else {
            best_lag as f64
        }
    } else {
        best_lag as f64
    };

    let bpm = (60.0 * frame_rate / refined_lag).clamp(60.0, 200.0);
    let period = refined_lag;

    let mut cum = vec![0.0f64; num_frames];
    let mut back = vec![0usize; num_frames];
    let win_lo = (0.65 * period).round().max(2.0) as usize;
    let win_hi = (1.5 * period).round() as usize;
    let tightness = 100.0f64;

    for i in 0..num_frames {
        let mut best_prev = 0.0f64;
        let mut best_idx = 0usize;
        if i >= win_lo {
            let start_p = i.saturating_sub(win_hi);
            let end_p = i - win_lo;
            for p in start_p..=end_p {
                let ratio = ((i - p) as f64 / period).ln();
                let pen = -tightness * ratio * ratio;
                let s = cum[p] + pen;
                if s > best_prev || best_idx == 0 {
                    best_prev = s;
                    best_idx = p;
                }
            }
        }
        cum[i] = env[i] + best_prev.max(0.0);
        back[i] = best_idx;
    }

    let tail_start = num_frames.saturating_sub((1.5 * period) as usize);
    let mut cur = tail_start;
    for i in tail_start..num_frames {
        if cum[i] > cum[cur] {
            cur = i;
        }
    }

    let mut beat_frames = Vec::new();
    while cur > 0 {
        beat_frames.push(cur);
        let prev = back[cur];
        if prev == 0 || prev >= cur {
            break;
        }
        cur = prev;
    }
    beat_frames.reverse();

    let beats: Vec<f64> = beat_frames
        .into_iter()
        .map(|f| (f * hop) as f64 / sample_rate as f64)
        .collect();

    BeatAnalysis {
        bpm,
        beats,
        duration,
    }
}

pub fn analyze_music_file(ffmpeg: &Path, path: &Path) -> Result<BeatAnalysis, String> {
    let sr = 22050;
    let samples = decode_audio_pcm_f32(ffmpeg, path, sr)?;
    Ok(detect_beats(&samples, sr))
}

/// Adjust clip trim ranges (start, end) so cuts/transitions land on music beats.
/// Each entry in clips is (trim_start, trim_end, original_duration).
pub fn snap_clips_to_beats(
    clips: &[(f64, f64, f64)],
    transition_dur: f64,
    beats: &[f64],
    min_keep_secs: f64,
) -> Vec<(f64, f64)> {
    if clips.is_empty() || beats.is_empty() {
        return clips.iter().map(|&(s, e, _)| (s, e)).collect();
    }

    let min_dur = min_keep_secs.max(transition_dur + 0.6);
    let mut out = Vec::with_capacity(clips.len());
    let mut timeline_pos = 0.0f64;

    for (idx, &(start, end, orig_dur)) in clips.iter().enumerate() {
        let cur_dur = (end - start).max(0.5);
        let target_cut = timeline_pos + cur_dur - if idx + 1 < clips.len() { transition_dur } else { 0.0 };

        let nearest = beats
            .iter()
            .copied()
            .min_by(|a, b| {
                (a - target_cut)
                    .abs()
                    .partial_cmp(&(b - target_cut).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

        let mut new_end = end;
        if let Some(beat_t) = nearest {
            let delta = beat_t - target_cut;
            if delta.abs() <= 2.0 {
                let candidate_end = (end + delta).clamp(start + min_dur, orig_dur);
                if candidate_end - start >= min_dur {
                    new_end = candidate_end;
                }
            }
        }

        let effective_dur = new_end - start;
        out.push((start, new_end));
        timeline_pos += effective_dur - if idx + 1 < clips.len() { transition_dur } else { 0.0 };
    }

    out
}
