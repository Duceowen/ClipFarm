//! Optional local AI via Ollama (http://localhost:11434).
//!
//! Everything here is opt-in: nothing runs unless the user turns on
//! "Enable Local AI (Ollama)" in Folders & Settings, and failures are reported
//! as quiet status text rather than error popups.

use image::imageops::{self, FilterType};
use image::{Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const DEFAULT_OLLAMA_URL: &str = "http://localhost:11434";
pub const DEFAULT_OLLAMA_MODEL: &str = "qwen2.5vl:7b";

pub(crate) const TILE_W: u32 = 384;
pub(crate) const TILE_H: u32 = 216;
pub(crate) const GAP: u32 = 6;

// ---------------------------------------------------------------- base64

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

// ---------------------------------------------------------------- HTTP

fn normalize_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if u.is_empty() {
        DEFAULT_OLLAMA_URL.to_string()
    } else if u.starts_with("http://") || u.starts_with("https://") {
        u.to_string()
    } else {
        format!("http://{u}")
    }
}

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Lists installed Ollama models (GET /api/tags). Err means Ollama isn't reachable.
pub fn list_models(url: &str, timeout_secs: u64) -> Result<Vec<String>, String> {
    let full = format!("{}/api/tags", normalize_url(url));
    let mut resp = agent(timeout_secs)
        .get(&full)
        .call()
        .map_err(|e| format!("Ollama not reachable: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Ollama returned HTTP {}", resp.status().as_u16()));
    }
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Could not read Ollama response: {e}"))?;
    parse_tags(&text)
}

pub fn parse_tags(text: &str) -> Result<Vec<String>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("Bad /api/tags JSON: {e}"))?;
    let mut out = Vec::new();
    if let Some(arr) = v.get("models").and_then(|m| m.as_array()) {
        for m in arr {
            if let Some(name) = m.get("name").or_else(|| m.get("model")).and_then(|n| n.as_str()) {
                out.push(name.to_string());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Uses the configured model if installed, otherwise a sensible vision fallback.
pub fn resolve_model(configured: &str, installed: &[String]) -> String {
    let cfg = configured.trim();
    if installed.is_empty() || installed.iter().any(|m| m == cfg) {
        return if cfg.is_empty() { DEFAULT_OLLAMA_MODEL.to_string() } else { cfg.to_string() };
    }
    if let Some(m) = installed.iter().find(|m| m.split(':').next() == Some(cfg)) {
        return m.clone();
    }
    if let Some(m) = installed.iter().find(|m| m.as_str() == DEFAULT_OLLAMA_MODEL) {
        return m.clone();
    }
    if let Some(m) = installed.iter().find(|m| {
        let l = m.to_ascii_lowercase();
        l.contains("vl") || l.contains("vision") || l.contains("llava") || l.contains("gemma3")
    }) {
        return m.clone();
    }
    if cfg.is_empty() { installed[0].clone() } else { cfg.to_string() }
}

/// Hard cap on generated tokens for every AI call, so a model that loops
/// (e.g. endless whitespace/newlines in JSON mode) can never run for minutes.
pub const MAX_PREDICT_TOKENS: u32 = 320;
pub const SCORE_PREDICT_TOKENS: u32 = 512;
/// Context size requested per call. Plenty for a prompt + one image + 320 tokens,
/// and avoids Ollama loading the model with a huge (e.g. 128k) context.
pub const REQUEST_NUM_CTX: u32 = 8192;
/// Overall time limit for one AI request (includes first-time model loading).
pub const AI_TIMEOUT_SECS: u64 = 90;

pub fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
}

/// Sampling settings for one AI call.
#[derive(Debug, Clone, Copy)]
pub struct GenOptions {
    pub temperature: f32,
    pub top_p: f32,
    pub seed: Option<u32>,
}

/// Frame/opener picking: low temperature for consistent, accurate selection.
pub const PICK_OPTS: GenOptions = GenOptions { temperature: 0.15, top_p: 0.9, seed: None };
/// Text suggestions: warmer sampling so a reroll gives fresh, punchy ideas.
pub const SUGGEST_TEMPERATURE: f32 = 0.75;

/// Builds the /api/generate request body (streaming, token-capped).
pub fn build_generate_body_opts_tokens(
    model: &str,
    prompt: &str,
    images_b64: Vec<String>,
    opts: GenOptions,
    num_predict: u32,
) -> Value {
    let mut options = serde_json::json!({
        "temperature": opts.temperature,
        "top_p": opts.top_p,
        "num_predict": num_predict,
        "num_ctx": REQUEST_NUM_CTX
    });
    if let Some(seed) = opts.seed {
        options["seed"] = serde_json::json!(seed);
    }
    serde_json::json!({
        "model": model,
        "prompt": prompt,
        "images": images_b64,
        "stream": true,
        "format": "json",
        "keep_alive": "5m",
        "options": options
    })
}

pub fn build_generate_body_opts(model: &str, prompt: &str, images_b64: Vec<String>, opts: GenOptions) -> Value {
    build_generate_body_opts_tokens(model, prompt, images_b64, opts, MAX_PREDICT_TOKENS)
}

pub fn build_generate_body(model: &str, prompt: &str, images_b64: Vec<String>) -> Value {
    build_generate_body_opts(model, prompt, images_b64, PICK_OPTS)
}

fn timeout_msg() -> String {
    format!("Ollama took longer than {AI_TIMEOUT_SECS}s and was stopped. Try again, or pick a smaller model.")
}

fn is_timeout(e: &ureq::Error) -> bool {
    matches!(e, ureq::Error::Timeout(_))
}

/// One streaming /api/generate call with optional JPEG images; returns the model text.
/// Streaming lets us enforce a wall-clock deadline and honour a Cancel flag: dropping
/// the connection makes Ollama stop generating right away.
pub fn generate(
    url: &str,
    model: &str,
    prompt: &str,
    images_jpeg: &[&[u8]],
    timeout_secs: u64,
    cancel: Option<&AtomicBool>,
    opts: GenOptions,
) -> Result<String, String> {
    generate_with_tokens(url, model, prompt, images_jpeg, timeout_secs, cancel, opts, MAX_PREDICT_TOKENS)
}

pub fn generate_with_tokens(
    url: &str,
    model: &str,
    prompt: &str,
    images_jpeg: &[&[u8]],
    timeout_secs: u64,
    cancel: Option<&AtomicBool>,
    opts: GenOptions,
    num_predict: u32,
) -> Result<String, String> {
    use std::io::BufRead;
    if is_cancelled(cancel) {
        return Err("Cancelled.".to_string());
    }
    let started = Instant::now();
    let deadline = Duration::from_secs(timeout_secs);
    let full = format!("{}/api/generate", normalize_url(url));
    let imgs: Vec<String> = images_jpeg.iter().map(|b| base64_encode(b)).collect();
    let body = build_generate_body_opts_tokens(model, prompt, imgs, opts, num_predict);
    let mut resp = agent(timeout_secs)
        .post(&full)
        .send_json(&body)
        .map_err(|e| {
            if is_timeout(&e) { timeout_msg() } else { format!("Ollama request failed (is Ollama running?): {e}") }
        })?;
    let status = resp.status().as_u16();
    if status != 200 {
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()))
            .unwrap_or(text);
        return Err(format!("Ollama error (HTTP {status}): {}", msg.trim()));
    }
    let reader = std::io::BufReader::new(resp.body_mut().as_reader());
    let mut out = String::new();
    let mut done = false;
    let mut done_reason = String::new();
    for line in reader.lines() {
        if is_cancelled(cancel) {
            return Err("Cancelled.".to_string());
        }
        if started.elapsed() > deadline {
            return Err(timeout_msg());
        }
        let line = line.map_err(|e| {
            if started.elapsed() >= deadline || e.to_string().to_lowercase().contains("timed out") {
                timeout_msg()
            } else {
                format!("Lost connection to Ollama: {e}")
            }
        })?;
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line).map_err(|e| format!("Bad Ollama JSON: {e}"))?;
        if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
            return Err(format!("Ollama error: {err}"));
        }
        if let Some(r) = v.get("response").and_then(|r| r.as_str()) {
            out.push_str(r);
        }
        if v.get("done").and_then(|d| d.as_bool()).unwrap_or(false) {
            done = true;
            done_reason = v.get("done_reason").and_then(|d| d.as_str()).unwrap_or("").to_string();
            break;
        }
    }
    if is_cancelled(cancel) {
        return Err("Cancelled.".to_string());
    }
    if out.trim().is_empty() {
        if done && done_reason == "length" {
            return Err("The AI hit its output limit without answering. Try again.".to_string());
        }
        return Err("Ollama returned an empty response.".to_string());
    }
    Ok(out)
}

// ---------------------------------------------------------------- images

pub fn encode_jpeg(img: &RgbaImage, quality: u8) -> Result<Vec<u8>, String> {
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    enc.encode_image(&rgb).map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok(buf)
}

/// Fits a frame within max_w x max_h and JPEG-encodes it.
pub fn frame_to_jpeg(img: &RgbaImage, max_w: u32, max_h: u32) -> Result<Vec<u8>, String> {
    let resized = if img.width() > max_w || img.height() > max_h {
        image::DynamicImage::ImageRgba8(img.clone())
            .resize(max_w, max_h, FilterType::Triangle)
            .to_rgba8()
    } else {
        img.clone()
    };
    encode_jpeg(&resized, 85)
}

/// 5x7 bitmap digits (each row is 5 bits, MSB = left).
const DIGITS: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
];

fn fill_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, c: Rgba<u8>) {
    for yy in y..(y + h).min(img.height()) {
        for xx in x..(x + w).min(img.width()) {
            img.put_pixel(xx, yy, c);
        }
    }
}

/// Numbered badge: orange border, near-black fill, white digits.
pub(crate) fn draw_badge(img: &mut RgbaImage, x: u32, y: u32, number: usize) {
    let scale = 5u32;
    let digits: Vec<usize> = number
        .to_string()
        .chars()
        .filter_map(|c| c.to_digit(10).map(|d| d as usize))
        .collect();
    let dw = 5 * scale;
    let gap = scale;
    let pad = 6;
    let bw = pad * 2 + digits.len() as u32 * dw + (digits.len().saturating_sub(1) as u32) * gap;
    let bh = pad * 2 + 7 * scale;
    fill_rect(img, x, y, bw, bh, Rgba([255, 113, 0, 255]));
    fill_rect(img, x + 3, y + 3, bw.saturating_sub(6), bh.saturating_sub(6), Rgba([10, 10, 12, 255]));
    let mut dx = x + pad;
    for d in digits {
        let glyph = DIGITS[d.min(9)];
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5u32 {
                if bits & (1 << (4 - col)) != 0 {
                    fill_rect(img, dx + col * scale, y + pad + row as u32 * scale, scale, scale, Rgba([255, 255, 255, 255]));
                }
            }
        }
        dx += dw + gap;
    }
}

/// Numbered (1..N) contact sheet of up to 8 frames.
pub fn build_contact_sheet(frames: &[RgbaImage]) -> RgbaImage {
    let n = frames.len().clamp(1, 8) as u32;
    let cols = if n <= 2 { n } else if n <= 4 { 2 } else if n <= 6 { 3 } else { 4 };
    let rows = (n + cols - 1) / cols;
    let w = cols * TILE_W + (cols + 1) * GAP;
    let h = rows * TILE_H + (rows + 1) * GAP;
    let mut sheet = RgbaImage::from_pixel(w, h, Rgba([18, 18, 22, 255]));
    for (i, f) in frames.iter().take(8).enumerate() {
        let c = i as u32 % cols;
        let r = i as u32 / cols;
        let x = GAP + c * (TILE_W + GAP);
        let y = GAP + r * (TILE_H + GAP);
        let fitted = image::DynamicImage::ImageRgba8(f.clone())
            .resize(TILE_W, TILE_H, FilterType::Triangle)
            .to_rgba8();
        let ox = x + (TILE_W - fitted.width()) / 2;
        let oy = y + (TILE_H - fitted.height()) / 2;
        imageops::overlay(&mut sheet, &fitted, ox as i64, oy as i64);
        draw_badge(&mut sheet, x + 8, y + 8, i + 1);
    }
    sheet
}

pub fn build_contact_sheet_jpeg(frames: &[RgbaImage]) -> Result<Vec<u8>, String> {
    encode_jpeg(&build_contact_sheet(frames), 85)
}

/// Evenly spread timestamps across a video, avoiding the very start/end.
pub fn spread_timestamps(duration: f64, n: usize) -> Vec<f64> {
    let n = n.max(1);
    let dur = duration.max(0.1);
    (0..n)
        .map(|i| {
            let frac = 0.04 + 0.92 * (i as f64 + 0.5) / n as f64;
            (dur * frac).clamp(0.0, (dur - 0.1).max(0.0))
        })
        .collect()
}

// ---------------------------------------------------------------- action scoring & sampling

const SCORE_W: u32 = 160;
const SCORE_H: u32 = 90;
const SCORE_W_OUT: u32 = 320;

/// Quick pure-Rust "how much visual action is in this frame" score (higher = more action).
/// Combines bright-highlight ratio (explosions, lasers, shield hits), colour saturation,
/// edge/contrast energy (ships, debris, detail) and overall contrast. Dark empty space,
/// black fades and flat menus score low.
pub fn action_score(img: &RgbaImage) -> f32 {
    if img.width() == 0 || img.height() == 0 {
        return 0.0;
    }
    let small = image::DynamicImage::ImageRgba8(img.clone())
        .resize_exact(SCORE_W, SCORE_H, FilterType::Triangle)
        .to_rgba8();
    let (w, h) = (SCORE_W as usize, SCORE_H as usize);
    let mut lum = vec![0f32; w * h];
    let mut sat_sum = 0f32;
    let mut bright = 0usize;
    let mut colorful_bright = 0usize;
    for (i, p) in small.pixels().enumerate() {
        let r = p[0] as f32 / 255.0;
        let g = p[1] as f32 / 255.0;
        let b = p[2] as f32 / 255.0;
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        lum[i] = l;
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        let sat = if mx > 0.01 { (mx - mn) / mx } else { 0.0 };
        sat_sum += sat;
        if l > 0.72 {
            bright += 1;
        }
        if l > 0.55 && sat > 0.35 {
            colorful_bright += 1;
        }
    }
    let n = (w * h) as f32;
    let mean = lum.iter().sum::<f32>() / n;
    let var = lum.iter().map(|l| (l - mean) * (l - mean)).sum::<f32>() / n;
    let std = var.sqrt();
    let mut edge = 0f32;
    let mut edge_n = 0f32;
    for y in 0..h {
        for x in 0..w {
            let c = lum[y * w + x];
            if x + 1 < w {
                edge += (lum[y * w + x + 1] - c).abs();
                edge_n += 1.0;
            }
            if y + 1 < h {
                edge += (lum[(y + 1) * w + x] - c).abs();
                edge_n += 1.0;
            }
        }
    }
    let edge = edge / edge_n.max(1.0);
    let bright_ratio = bright as f32 / n;
    let cb_ratio = colorful_bright as f32 / n;
    let sat_mean = sat_sum / n;

    let mut score = 3.0 * bright_ratio.min(0.5)
        + 3.0 * cb_ratio.min(0.5)
        + 1.2 * sat_mean
        + 6.0 * edge.min(0.25)
        + 1.0 * std.min(0.4);
    // Penalise near-black frames (fades, loading) and blown-out white flashes.
    if mean < 0.05 {
        score *= 0.15;
    } else if mean < 0.10 {
        score *= 0.6;
    }
    if mean > 0.93 {
        score *= 0.5;
    }
    score
}

/// How many candidate timestamps to scan for a span of this length.
pub fn candidate_count(duration: f64) -> usize {
    if duration <= 0.0 {
        return 24;
    }
    // Aim for ~1 sample every 1.5s so 1-2s explosions aren't skipped, within 24..=96.
    ((duration / 1.5).ceil() as usize).clamp(24, 96)
}

/// Picks up to "want" high-scoring, well-separated indices (returned in time order).
/// "times" and "scores" are parallel arrays in time order.
pub fn select_peaks(times: &[f64], scores: &[f32], want: usize, min_gap: f64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..times.len().min(scores.len())).collect();
    order.sort_by(|&a, &b| {
        scores[b]
            .partial_cmp(&scores[a])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    let mut gap = min_gap.max(0.0);
    let mut chosen: Vec<usize> = Vec::new();
    for _ in 0..6 {
        chosen.clear();
        for &i in &order {
            if chosen.len() >= want {
                break;
            }
            if chosen.iter().all(|&j| (times[j] - times[i]).abs() >= gap) {
                chosen.push(i);
            }
        }
        if chosen.len() >= want || chosen.len() >= order.len() || gap <= 0.0 {
            break;
        }
        gap *= 0.5;
    }
    chosen.sort_by(|&a, &b| times[a].partial_cmp(&times[b]).unwrap_or(std::cmp::Ordering::Equal));
    chosen
}

/// Splits a concatenated PNG stream (ffmpeg image2pipe) into individual PNGs.
pub fn split_png_stream(data: &[u8]) -> Vec<&[u8]> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() && data[pos..pos + 8] == SIG {
        let start = pos;
        let mut p = pos + 8;
        let mut end = None;
        while p + 8 <= data.len() {
            let len = u32::from_be_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
            let ctype = &data[p + 4..p + 8];
            let next = p + 12 + len;
            if next > data.len() {
                break;
            }
            if ctype == b"IEND" {
                end = Some(next);
                break;
            }
            p = next;
        }
        match end {
            Some(e) => {
                out.push(&data[start..e]);
                pos = e;
            }
            None => break,
        }
    }
    out
}

/// Decodes frames sampled evenly at "fps_rate" between "start" and "end" in ONE ffmpeg pass
/// (low-res, fast). Returns (timestamp, frame) pairs.
fn sample_frames_range(
    ffmpeg: &Path,
    video: &Path,
    start: f64,
    end: f64,
    fps_rate: f64,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(f64, RgbaImage)>, String> {
    if is_cancelled(cancel) {
        return Err("Cancelled.".to_string());
    }
    let span = (end - start).max(0.1);
    let mut c = crate::ffmpeg::cmd_no_window(ffmpeg);
    c.args(["-hide_banner", "-nostdin", "-v", "error"]);
    if start > 0.01 {
        c.args(["-ss", &format!("{start:.3}")]);
    }
    c.arg("-i").arg(video);
    c.args([
        "-t",
        &format!("{span:.3}"),
        "-vf",
        &format!("fps={fps_rate:.5},scale={SCORE_W_OUT}:-2"),
        "-an",
        "-sn",
        "-f",
        "image2pipe",
        "-vcodec",
        "png",
        "-",
    ]);
    let out = c.output().map_err(|e| format!("Failed to run ffmpeg: {e}"))?;
    let pngs = split_png_stream(&out.stdout);
    if pngs.is_empty() {
        return Err(format!(
            "Could not sample frames: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let mut res = Vec::with_capacity(pngs.len());
    for (i, p) in pngs.iter().enumerate() {
        if let Ok(img) = crate::thumbnail::decode_png_rgba(p) {
            // fps filter emits frames at the centre of each interval.
            let ts = start + (i as f64 + 0.5) / fps_rate;
            res.push((ts.min((end - 0.05).max(start)), img));
        }
    }
    Ok(res)
}

/// Fast path: decode only keyframes (OBS writes one about every 1-4s), which is ~10x faster than
/// decoding every 4K frame. Timestamps come from the showinfo filter (relative to the seek point).
fn sample_keyframes_range(
    ffmpeg: &Path,
    video: &Path,
    start: f64,
    end: f64,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(f64, RgbaImage)>, String> {
    if is_cancelled(cancel) {
        return Err("Cancelled.".to_string());
    }
    let span = (end - start).max(0.1);
    let mut c = crate::ffmpeg::cmd_no_window(ffmpeg);
    c.args(["-hide_banner", "-nostdin", "-v", "info", "-skip_frame", "nokey"]);
    if start > 0.01 {
        c.args(["-ss", &format!("{start:.3}")]);
    }
    c.arg("-i").arg(video);
    c.args([
        "-t",
        &format!("{span:.3}"),
        "-vf",
        &format!("scale={SCORE_W_OUT}:-2,showinfo"),
        "-an",
        "-sn",
        "-fps_mode",
        "passthrough",
        "-f",
        "image2pipe",
        "-vcodec",
        "png",
        "-",
    ]);
    let out = c.output().map_err(|e| format!("Failed to run ffmpeg: {e}"))?;
    let pngs = split_png_stream(&out.stdout);
    let log = String::from_utf8_lossy(&out.stderr);
    let times = parse_showinfo_times(&log);
    if pngs.is_empty() || times.len() != pngs.len() {
        return Err("Keyframe sampling unavailable.".to_string());
    }
    let mut res = Vec::with_capacity(pngs.len());
    for (p, t) in pngs.iter().zip(times.iter()) {
        if let Ok(img) = crate::thumbnail::decode_png_rgba(p) {
            res.push(((start + t).min((end - 0.05).max(start)), img));
        }
    }
    Ok(res)
}

/// Extracts pts_time values from ffmpeg showinfo log lines, in order.
pub fn parse_showinfo_times(log: &str) -> Vec<f64> {
    let mut out = Vec::new();
    for line in log.lines() {
        if !line.contains("Parsed_showinfo") {
            continue;
        }
        if let Some(pos) = line.find("pts_time:") {
            let rest = &line[pos + "pts_time:".len()..];
            let num: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                .collect();
            if let Ok(v) = num.parse::<f64>() {
                out.push(v.max(0.0));
            }
        }
    }
    out
}

/// Samples candidate frames across a span: keyframes first (fast), falling back to evenly
/// spaced full decoding when the file has too few keyframes.
pub(crate) fn sample_candidates(
    ffmpeg: &Path,
    video: &Path,
    start: f64,
    end: f64,
    want: usize,
    min_ok: usize,
    cancel: Option<&AtomicBool>,
) -> Vec<(f64, RgbaImage)> {
    let span = (end - start).max(0.1);
    if let Ok(kf) = sample_keyframes_range(ffmpeg, video, start, end, cancel) {
        // Need reasonably dense coverage (no gaps much larger than ~6s) to catch short action.
        let dense_enough = kf.len() >= min_ok && (kf.len() as f64) >= span / 6.0;
        if dense_enough {
            return kf;
        }
    }
    sample_frames_range(ffmpeg, video, start, end, want as f64 / span, cancel).unwrap_or_default()
}

/// Scans a span for its peak-action moments: dense low-res sampling + action scoring,
/// then the top "want" distinct peaks. Each chosen peak is re-grabbed at tile resolution.
/// Falls back to evenly spread frames if dense sampling fails.
fn peak_action_frames(
    ffmpeg: &Path,
    video: &Path,
    start: f64,
    end: f64,
    want: usize,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<f64>, Vec<RgbaImage>, usize), String> {
    let span = (end - start).max(0.1);
    let n = candidate_count(span);
    let rate = n as f64 / span;
    let _ = rate;
    let dense = sample_candidates(ffmpeg, video, start, end, n, 8, cancel);
    if dense.len() >= 2 {
        let times: Vec<f64> = dense.iter().map(|(t, _)| *t).collect();
        let scores: Vec<f32> = dense.iter().map(|(_, f)| action_score(f)).collect();
        let gap = (span / (want.max(1) as f64 * 2.0)).max(0.75);
        let picks = select_peaks(&times, &scores, want, gap);
        let mut kept_t = Vec::new();
        let mut kept_f = Vec::new();
        for i in picks {
            if is_cancelled(cancel) {
                return Err("Cancelled.".to_string());
            }
            let ts = times[i];
            let img = crate::ffmpeg::grab_frame_png(ffmpeg, video, ts, Some(TILE_W))
                .ok()
                .and_then(|p| crate::thumbnail::decode_png_rgba(&p).ok())
                .unwrap_or_else(|| dense[i].1.clone());
            kept_t.push(ts);
            kept_f.push(img);
        }
        if !kept_f.is_empty() {
            return Ok((kept_t, kept_f, dense.len()));
        }
    }
    // Fallback: evenly spread frames.
    let mut kept_t = Vec::new();
    let mut kept_f = Vec::new();
    for ts in spread_timestamps(span, want).into_iter().map(|t| t + start) {
        if let Ok(png) = crate::ffmpeg::grab_frame_png(ffmpeg, video, ts, Some(TILE_W)) {
            if let Ok(img) = crate::thumbnail::decode_png_rgba(&png) {
                kept_t.push(ts);
                kept_f.push(img);
            }
        }
    }
    if kept_f.is_empty() {
        return Err("Could not extract frames from this video.".to_string());
    }
    Ok((kept_t, kept_f, 0))
}

// ---------------------------------------------------------------- parsing model output

/// First balanced JSON object in possibly messy model text (fences, prose).
pub fn extract_json_object(text: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        if v.is_object() {
            return Some(v);
        }
    }
    let bytes = text.as_bytes();
    let mut start: Option<usize> = None;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' if depth > 0 => in_str = true,
            b'{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = start {
                        if let Ok(v) = serde_json::from_str::<Value>(&text[s..=i]) {
                            return Some(v);
                        }
                        start = None;
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn value_as_index(v: &Value) -> Option<usize> {
    if let Some(n) = v.as_u64() {
        return Some(n as usize);
    }
    if let Some(f) = v.as_f64() {
        return Some(f.round().max(0.0) as usize);
    }
    if let Some(s) = v.as_str() {
        let digits: String = s
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit())
            .collect();
        return digits.parse().ok();
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
pub struct PickResult {
    /// 1-based tile number.
    pub best: usize,
    pub reason: String,
}

fn clean_reason(text: &str) -> String {
    let t = text.replace("```json", "").replace("```", "");
    t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect()
}

/// Parses {"best": N, "reason": "..."} with fallbacks for messy output.
pub fn parse_pick(text: &str, count: usize) -> Result<PickResult, String> {
    let count = count.max(1);
    if let Some(v) = extract_json_object(text) {
        let best = ["best", "best_frame", "best_clip", "pick", "choice", "frame", "clip", "index", "number"]
            .iter()
            .find_map(|k| v.get(*k).and_then(value_as_index));
        let reason = ["reason", "why", "explanation", "description"]
            .iter()
            .find_map(|k| v.get(*k).and_then(|r| r.as_str()).map(|s| s.trim().to_string()))
            .unwrap_or_default();
        if let Some(b) = best {
            if b >= 1 && b <= count {
                return Ok(PickResult { best: b, reason });
            }
        }
    }
    let lower = text.to_ascii_lowercase();
    let mut found: Option<usize> = None;
    'outer: for key in ["best", "pick", "choose", "frame", "clip", "tile", "#", "number"] {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(key) {
            let at = from + pos + key.len();
            let rest = &lower[at..];
            let window: String = rest.chars().take(14).collect();
            let digits: String = window
                .chars()
                .skip_while(|c| !c.is_ascii_digit())
                .take_while(|c| c.is_ascii_digit())
                .collect();
            // only accept if nothing alphabetic separates key and digits except short words like "is", "frame"
            let prefix: String = window.chars().take_while(|c| !c.is_ascii_digit()).collect();
            if prefix.chars().filter(|c| c.is_alphabetic()).count() <= 12 {
                if let Ok(n) = digits.parse::<usize>() {
                    if n >= 1 && n <= count {
                        found = Some(n);
                        break 'outer;
                    }
                }
            }
            from = at;
        }
    }
    if found.is_none() {
        for tok in lower.split(|c: char| !c.is_ascii_digit()) {
            if let Ok(n) = tok.parse::<usize>() {
                if n >= 1 && n <= count {
                    found = Some(n);
                    break;
                }
            }
        }
    }
    match found {
        Some(b) => Ok(PickResult { best: b, reason: clean_reason(text) }),
        None => Err(format!(
            "Couldn't read the AI's pick from: {}",
            text.trim().chars().take(160).collect::<String>()
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SuggestResult {
    pub thumb_lines: Vec<String>,
    pub title: String,
    pub tags: String,
}

fn push_unique(out: &mut Vec<String>, s: &str) {
    let s = s
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == '*' || c == '`')
        .trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')' | '-' | ' '))
        .trim()
        .trim_matches('"')
        .to_string();
    if !s.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&s)) {
        out.push(s);
    }
}

fn limit_tags(tags: &str) -> String {
    if tags.chars().count() <= 500 {
        return tags.trim().to_string();
    }
    let mut cut = String::new();
    for part in tags.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let candidate = if cut.is_empty() { p.to_string() } else { format!("{cut}, {p}") };
        if candidate.chars().count() > 500 {
            break;
        }
        cut = candidate;
    }
    cut
}

/// Parses {"thumb_lines": [...], "title": "...", "tags": "..." | [...]} with fallbacks.
pub fn parse_suggestions(text: &str) -> Result<SuggestResult, String> {
    let mut res = SuggestResult::default();
    if let Some(v) = extract_json_object(text) {
        for key in ["candidates", "thumb_lines", "thumbnail_text", "thumbnail_lines", "lines", "texts", "options", "top_text"] {
            if let Some(arr) = v.get(key).and_then(|a| a.as_array()) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push_unique(&mut res.thumb_lines, s);
                    }
                }
            } else if let Some(s) = v.get(key).and_then(|a| a.as_str()) {
                for part in s.split(['\n', '|']) {
                    push_unique(&mut res.thumb_lines, part);
                }
            }
        }
        for key in ["title", "video_title", "youtube_title"] {
            if let Some(s) = v.get(key).and_then(|a| a.as_str()) {
                res.title = s.trim().to_string();
                break;
            }
        }
        for key in ["tags", "youtube_tags", "keywords"] {
            if let Some(t) = v.get(key) {
                if let Some(s) = t.as_str() {
                    res.tags = s.trim().to_string();
                } else if let Some(arr) = t.as_array() {
                    res.tags = arr
                        .iter()
                        .filter_map(|x| x.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ");
                }
                if !res.tags.is_empty() {
                    break;
                }
            }
        }
    }
    if res.thumb_lines.is_empty() && res.title.is_empty() {
        for line in text.lines() {
            let l = line.trim();
            let ll = l.to_ascii_lowercase();
            let is_title = ll.trim_start_matches('*').starts_with("title");
            let is_tags = ll.trim_start_matches('*').starts_with("tags");
            if (is_title || is_tags) && l.contains(':') {
                if let Some((_, rest)) = l.split_once(':') {
                    let val = rest.trim().trim_matches(|c| c == '"' || c == '*').to_string();
                    if is_title && res.title.is_empty() {
                        res.title = val;
                    } else if is_tags && res.tags.is_empty() {
                        res.tags = val;
                    }
                }
                continue;
            }
            if l.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '*')
                || (l.starts_with('"') && l.len() > 2)
            {
                push_unique(&mut res.thumb_lines, l.trim_start_matches('*'));
            }
        }
    }
    res.thumb_lines.truncate(12);
    res.tags = limit_tags(&res.tags);
    if res.thumb_lines.is_empty() && res.title.is_empty() {
        Err(format!(
            "Couldn't read the AI's suggestions from: {}",
            text.trim().chars().take(160).collect::<String>()
        ))
    } else {
        Ok(res)
    }
}

// ---------------------------------------------------------------- prompts

fn vibe_clause(vibe: &str) -> String {
    let v = vibe.trim();
    if v.is_empty() {
        String::new()
    } else {
        format!(" The creator describes their channel/vibe as: \"{}\". Match that game, tone and style.", v.chars().take(200).collect::<String>())
    }
}

pub fn prompt_best_frame(count: usize, filename: &str, vibe: &str) -> String {
    format!(
        "This image is a contact sheet of {count} numbered frames (numbers 1 to {count} in the top-left corner of each tile) \
from the video \"{filename}\". These frames were pre-selected as the most action-packed moments, so compare them carefully. \
You are choosing a YouTube thumbnail frame. Pick the single frame with the most visual drama and the cleanest composition: \
a visible explosion, fireball or debris, bright laser/weapon fire hitting a target, a shield breaking, a ship being destroyed, \
or close-up combat with a large, clearly visible subject. Prefer frames where the action is big and near the centre, sharp, \
and easy to read at small thumbnail size. Avoid dark, empty, blurry, distant, cluttered HUD-only, menu or loading frames.{} \
Reply with JSON only: {{\"best\": <number 1-{count}>, \"reason\": \"<short reason, max 15 words>\"}}",
        vibe_clause(vibe)
    )
}

pub fn prompt_best_opener(count: usize, names: &[String], vibe: &str) -> String {
    let list = names
        .iter()
        .enumerate()
        .map(|(i, n)| format!("{}: {}", i + 1, n))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "This image is a contact sheet of {count} numbered frames (numbers 1 to {count}). Each tile shows the most \
action-packed moment found inside one video clip that will be stitched into one YouTube video. Clips: {list}. \
Pick the clip whose peak moment would hook viewers in the first 3 seconds: instant action, an explosion or kill, \
a dramatic close-up confrontation, bright and clear, something that makes people want to keep watching. \
Avoid dark, empty, slow or confusing frames.{} \
Reply with JSON only: {{\"best\": <number 1-{count}>, \"reason\": \"<short reason, max 15 words>\"}}",
        vibe_clause(vibe)
    )
}

pub fn prompt_suggest(filename: &str, vibe: &str) -> String {
    let stem = Path::new(filename).file_stem().and_then(|s| s.to_str()).unwrap_or(filename);
    format!(
        "You are a YouTube thumbnail copywriter for gaming videos. This image is the thumbnail frame of a video whose file \
is named \"{stem}\".{} \
\nThe file name is the creator's own title idea: it tells you the theme and joke of the video. Work out from the file name \
and the frame who is on the receiving end and what happens to them.\n\
\nWrite 5 candidate thumbnail lines. Each candidate is 2 to 4 words, ALL CAPS.\n\
- Write them the way a cheeky creator talks to viewers: taunts, reactions, jokes, warnings or teases about the victim's bad moment.\n\
- Use punchy emotional words (fear, panic, regret, surprise, trouble, mistake, caught, sorry, bye, doomed).\n\
- Do NOT mention the name of the game.\n\
- Do NOT write technical damage, hull, shield, system or HUD status reports (bad: \"CRITICALLY DAMAGED\", \"SYSTEM CRASH LOOMS\").\n\
- Do NOT copy the file name, and no generic labels like \"SPACE COMBAT\", \"GAMEPLAY\", \"GAMING\", \"EPIC\".\n\
Then give a catchy YouTube title of 50 to 75 characters in normal capitalization, in a real creator's voice, built on the \
file name's story. Not ALL CAPS and not in the form \"Game: Filename\".\n\
Then give 14 different YouTube tags, comma-separated, mostly 2 to 4 word search phrases people actually type. \
Only name a specific game if it is in the file name or the channel/vibe hint; never guess a game or name a different game.\
Write every thumbnail line, the title, and every tag in English only: plain ASCII letters, numbers, and spaces. \
No Chinese, Japanese, Korean, CJK, emoji, or any other non-Latin characters.\n\
Reply with JSON only: {{\"candidates\": [\"...\", \"...\", \"...\", \"...\", \"...\"], \"title\": \"...\", \"tags\": \"tag1, tag2, ...\"}}",
        vibe_clause(vibe)
    )
}

// ---------------------------------------------------------------- suggestion cleanup

const BLAND_LINES: [&str; 26] = [
    "SPACE COMBAT", "GAMEPLAY", "GAMING", "EPIC", "ACTION", "EPIC BATTLE", "EPIC GAMEPLAY", "SPACE BATTLE",
    "GAMING VIDEO", "GAME PLAY", "COMBAT", "SPACE", "BATTLE", "EPIC MOMENT", "GAME", "VIDEO GAME",
    "INTENSE COMBAT", "SPACE GAME", "GAMING CLIP", "EPIC GAMING", "BEST GAMEPLAY", "SPACE FIGHT",
    "DEAD", "LAME", "NO BIG DEAL", "IN THE ZONE",
];

/// Franchises a small vision model tends to guess wrongly. Dropped from tags unless the file
/// name or vibe hint actually mentions them.
const OTHER_FRANCHISES: [&str; 12] = [
    "star citizen", "star wars", "starcraft", "star trek", "battlefront", "kotor", "eve online",
    "no man's sky", "no mans sky", "mass effect", "halo", "destiny",
];

const STATUS_WORDS: [&str; 12] = [
    "DAMAGED", "SYSTEM", "SYSTEMS", "HULL", "SHIELD", "SHIELDS", "CRITICAL", "CRITICALLY", "FAILURE",
    "FAILURES", "MALFUNCTION", "STATUS",
];

const HOOK_WORDS: [&str; 44] = [
    "YOU", "YOUR", "YOU'RE", "YOURE", "DOOMED", "CAUGHT", "TRAPPED", "REGRET", "WRONG", "BYE", "RUN",
    "PANIC", "SURPRISE", "OOPS", "MISTAKE", "TROUBLE", "NEXT", "NOPE", "MERCY", "NEVER", "TOO", "BAD",
    "LUCK", "SCARED", "FRIGHT", "AMBUSH", "AMBUSHED", "HUNTED", "RAIDED", "TRAP", "WATCH", "OUT", "NOWHERE",
    "HIDE", "SORRY", "CHOSE", "PICKED", "SAW", "SEE", "COMING", "DONE", "OVER", "END", "GOTCHA",
];

fn norm_words(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_alphanumeric() || c == '\'' || c == '\u{2019}' { c.to_ascii_uppercase() } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn stem_of(filename: &str) -> String {
    Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename)
        .to_string()
}

/// Fraction of the line's words that also appear in the file name.
fn filename_overlap(line_n: &str, stem_n: &str) -> f32 {
    let words: Vec<&str> = line_n.split_whitespace().collect();
    if words.is_empty() {
        return 0.0;
    }
    let stem_words: Vec<&str> = stem_n.split_whitespace().collect();
    let hit = words.iter().filter(|w| w.len() > 1 && stem_words.contains(w)).count();
    hit as f32 / words.len() as f32
}

fn mentions_game(line_n: &str, vibe: &str) -> bool {
    let v = norm_words(vibe);
    let games = ["STAR CITIZEN", "STAR WARS"];
    games.iter().any(|g| {
        let gn = norm_words(g);
        let in_line = format!(" {line_n} ").contains(&format!(" {gn} "));
        let in_vibe = format!(" {v} ").contains(&format!(" {gn} "));
        let _ = in_vibe;
        in_line
    })
}

/// Scores one candidate thumbnail line; None = reject.
fn score_line(up: &str, stem_n: &str, vibe: &str) -> Option<f32> {
    let n = norm_words(up);
    if n.is_empty() || BLAND_LINES.contains(&n.as_str()) {
        return None;
    }
    let words: Vec<&str> = n.split_whitespace().collect();
    if words.len() > 5 || up.chars().count() > 32 {
        return None;
    }
    if !stem_n.is_empty() && (n == stem_n || filename_overlap(&n, stem_n) >= 0.75) {
        return None;
    }
    if mentions_game(&n, vibe) {
        return None;
    }
    let mut score = 0f32;
    score += match words.len() {
        2..=4 => 3.0,
        1 => -1.0,
        _ => 0.5,
    };
    if words.iter().any(|w| STATUS_WORDS.contains(w)) {
        score -= 3.0;
    }
    let hooks = words.iter().filter(|w| HOOK_WORDS.contains(w)).count();
    score += (hooks as f32 * 0.8).min(2.4);
    if up.contains('!') || up.contains('?') {
        score += 0.3;
    }
    if up.contains(':') {
        score -= 1.0;
    }
    Some(score)
}

/// Cleans, filters and ranks candidate thumbnail lines, returning the best (up to 3), ALL CAPS.
pub fn rank_thumb_lines(lines: &[String], filename: &str, vibe: &str) -> Vec<String> {
    let stem_n = norm_words(&stem_of(filename));
    let mut scored: Vec<(f32, usize, String)> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let normalized = ascii_normalize(l);
        if !normalized.chars().all(|c| c.is_ascii()) || ascii_alnum_count(&normalized) < 2 {
            continue;
        }
        let cleaned: String = normalized
            .trim()
            .trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')' | '-' | ' '))
            .trim_matches(|c| c == '"' || c == '\'' || c == '*' || c == '\u{60}')
            .replace('#', "");
        let up = cleaned.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase();
        let Some(sc) = score_line(&up, &stem_n, vibe) else { continue };
        let n = norm_words(&up);
        if scored.iter().any(|(_, _, o)| norm_words(o) == n) {
            continue;
        }
        scored.push((sc, i, up));
    }
    // Prefer positive-scoring lines; if fewer than 2 survive, allow mildly negative ones too.
    let good = scored.iter().filter(|(s, _, _)| *s > 0.0).count();
    if good < 2 {
        scored.retain(|(s, _, _)| *s > -2.0);
    } else {
        scored.retain(|(s, _, _)| *s > 0.0);
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    // Avoid 3 lines that all start with the same word (e.g. "YOU'RE ...").
    let mut out: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for (_, _, l) in scored {
        let first = norm_words(&l).split_whitespace().next().unwrap_or("").to_string();
        let same = out
            .iter()
            .filter(|o| norm_words(o).split_whitespace().next().unwrap_or("") == first)
            .count();
        if same >= 1 && out.len() < 3 {
            skipped.push(l);
        } else if out.len() < 3 {
            out.push(l);
        }
    }
    for l in skipped {
        if out.len() >= 3 {
            break;
        }
        out.push(l);
    }
    out
}

/// Back-compat wrapper (no vibe).
pub fn clean_thumb_lines(lines: &[String], filename: &str) -> Vec<String> {
    rank_thumb_lines(lines, filename, "")
}


/// Map common typographic punctuation to ASCII, then decide if the text is plain ASCII.
fn ascii_normalize(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' | '\u{201B}' | '\u{2032}' => '\'',
            '\u{201C}' | '\u{201D}' | '\u{201F}' | '\u{2033}' => '"',
            '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            '\u{00A0}' | '\u{2007}' | '\u{202F}' => ' ',
            '\u{2026}' => '.',
            other => other,
        })
        .collect()
}

fn ascii_alnum_count(s: &str) -> usize {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).count()
}

/// True when text is plain ASCII and has at least 2 ASCII letters/digits.
pub fn is_plain_english(s: &str) -> bool {
    let n = ascii_normalize(s);
    n.chars().all(|c| c.is_ascii()) && ascii_alnum_count(&n) >= 2
}

/// Title case for a title the model returned in ALL CAPS; leaves mixed-case titles alone.
pub fn fix_title_case(title: &str) -> String {
    let normalized = ascii_normalize(title);
    if !normalized.chars().all(|c| c.is_ascii()) || ascii_alnum_count(&normalized) < 2 {
        return String::new();
    }
    let t = normalized.trim().trim_matches('"').trim().to_string();
    let letters: Vec<char> = t.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() < 8 || !letters.iter().all(|c| c.is_uppercase()) {
        return t;
    }
    const SMALL: [&str; 14] = ["a", "an", "the", "and", "or", "of", "in", "on", "to", "for", "at", "by", "vs", "is"];
    t.split(' ')
        .enumerate()
        .map(|(i, w)| {
            let lw = w.to_lowercase();
            let core = lw.trim_matches(|c: char| !c.is_alphanumeric());
            if i > 0 && SMALL.contains(&core) {
                return lw;
            }
            let mut cs = lw.chars();
            match cs.next() {
                Some(f) => f.to_uppercase().collect::<String>() + cs.as_str(),
                None => lw,
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Cleans tags: trims, de-duplicates (case-insensitive), drops empties and wrongly guessed
/// franchises, keeps <= 500 chars.
pub fn clean_tags_ctx(tags: &str, filename: &str, vibe: &str) -> String {
    let context = format!("{} {}", stem_of(filename), vibe).to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for t in tags.split([',', '\n', ';']) {
        let normalized = ascii_normalize(t);
        let t = normalized.trim().trim_start_matches('#').trim();
        if t.is_empty() || out.iter().any(|o| o.eq_ignore_ascii_case(t)) {
            continue;
        }
        // Drop CJK / emoji / any remaining non-ASCII so tofu boxes can never appear.
        if !t.chars().all(|c| c.is_ascii()) || ascii_alnum_count(t) < 2 {
            continue;
        }
        let tl = t.to_lowercase();
        if OTHER_FRANCHISES.iter().any(|f| tl.contains(f) && !context.contains(f)) {
            continue;
        }
        out.push(t.to_string());
    }
    limit_tags(&out.join(", "))
}

pub fn clean_tags(tags: &str) -> String {
    clean_tags_ctx(tags, "", "")
}

/// Random seed so clicking Suggest again rerolls fresh ideas.
pub(crate) fn suggest_opts() -> GenOptions {
    use rand::Rng;
    GenOptions {
        temperature: SUGGEST_TEMPERATURE,
        top_p: 0.9,
        seed: Some(rand::thread_rng().gen::<u32>() % 1_000_000_000),
    }
}

// ---------------------------------------------------------------- high-level jobs

#[derive(Debug, Clone)]
pub struct BestFrameOutcome {
    pub best: usize,
    pub timestamp: f64,
    pub reason: String,
    pub raw: String,
    /// How many candidate frames were scanned and scored before picking the contact sheet.
    pub scanned: usize,
    /// Timestamps of the contact-sheet tiles (peak-action frames), in tile order.
    pub candidates: Vec<f64>,
}

/// Scans ~24-96 candidate frames, scores visual action, builds one numbered contact sheet of the
/// top 8 distinct peak-action frames, and asks Ollama once.
pub fn pick_best_frame(
    ffmpeg: &Path,
    video: &Path,
    duration: f64,
    url: &str,
    model: &str,
    cancel: Option<&AtomicBool>,
    vibe: &str,
) -> Result<BestFrameOutcome, String> {
    let end = (duration - 0.2).max(0.1);
    let (kept, frames, scanned) = peak_action_frames(ffmpeg, video, 0.0, end, 8, cancel)?;
    if is_cancelled(cancel) {
        return Err("Cancelled.".to_string());
    }
    let sheet = build_contact_sheet_jpeg(&frames)?;
    let name = video.file_name().and_then(|s| s.to_str()).unwrap_or("video");
    let prompt = prompt_best_frame(frames.len(), name, vibe);
    let text = generate(url, model, &prompt, &[&sheet], AI_TIMEOUT_SECS, cancel, PICK_OPTS)?;
    let pick = parse_pick(&text, frames.len())?;
    Ok(BestFrameOutcome {
        best: pick.best,
        timestamp: kept[pick.best - 1],
        reason: pick.reason,
        raw: text,
        scanned,
        candidates: kept,
    })
}

pub fn suggest_text(
    frame: &RgbaImage,
    filename: &str,
    url: &str,
    model: &str,
    cancel: Option<&AtomicBool>,
    vibe: &str,
) -> Result<(SuggestResult, String), String> {
    let jpg = frame_to_jpeg(frame, 768, 432)?;
    let prompt = prompt_suggest(filename, vibe);
    let mut raw_all = String::new();
    let mut last: Option<SuggestResult> = None;
    // One retry if every line came back bland/literal or the reply was unreadable.
    for _ in 0..2 {
        let text = generate(url, model, &prompt, &[&jpg], AI_TIMEOUT_SECS, cancel, suggest_opts())?;
        raw_all = text.clone();
        if let Ok(mut res) = parse_suggestions(&text) {
            res.thumb_lines = rank_thumb_lines(&res.thumb_lines, filename, vibe);
            res.tags = clean_tags_ctx(&res.tags, filename, vibe);
            res.title = fix_title_case(&res.title);
            if !res.thumb_lines.is_empty() {
                return Ok((res, text));
            }
            last = Some(res);
        }
        if is_cancelled(cancel) {
            return Err("Cancelled.".to_string());
        }
    }
    match last {
        Some(r) if !r.title.is_empty() => Ok((r, raw_all)),
        _ => Err("The AI only returned bland text. Try again.".to_string()),
    }
}

#[derive(Debug, Clone)]
pub struct OpenerOutcome {
    /// Paths of the clips shown to the model, in tile order.
    pub candidates: Vec<PathBuf>,
    pub best: usize,
    pub reason: String,
    /// Timestamp of the peak-action frame used for each candidate clip.
    pub peak_times: Vec<f64>,
}

/// clips: (path, duration, trim_range). For each clip, samples several frames across its
/// (trimmed) span and uses that clip's highest-action frame on the contact sheet.
pub fn pick_opener(
    ffmpeg: &Path,
    ffprobe: Option<&Path>,
    clips: &[(PathBuf, Option<f64>, Option<(f64, f64)>)],
    url: &str,
    model: &str,
    cancel: Option<&AtomicBool>,
    vibe: &str,
) -> Result<OpenerOutcome, String> {
    let mut frames = Vec::new();
    let mut candidates = Vec::new();
    let mut names = Vec::new();
    let mut peak_times = Vec::new();
    // When there are more than 8 clips, pre-rank across the whole set using fast FFmpeg
    // action scoring so a great opener at clip #25 isn't ignored.
    let mut selected_indices: Vec<usize> = if clips.len() <= 8 {
        (0..clips.len()).collect()
    } else {
        let mut quick_ranked: Vec<(usize, f32)> = Vec::with_capacity(clips.len());
        for (idx, (path, dur, trim)) in clips.iter().enumerate() {
            if is_cancelled(cancel) {
                return Err("Cancelled.".to_string());
            }
            let d = dur
                .or_else(|| ffprobe.and_then(|fp| crate::ffmpeg::probe_video(fp, path).ok().map(|i| i.duration)))
                .unwrap_or(10.0);
            let (s, e) = match trim {
                Some((s, e)) if *e > *s => (*s, *e),
                _ => (0.0, (d - 0.1).max(0.1)),
            };
            let mut best_sc = 0.0f32;
            for (_ts, img) in sample_candidates(ffmpeg, path, s, e, 3, 2, cancel) {
                best_sc = best_sc.max(action_score(&img));
            }
            quick_ranked.push((idx, best_sc));
        }
        quick_ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        quick_ranked.into_iter().take(8).map(|(i, _)| i).collect()
    };
    selected_indices.sort_unstable();
    for idx in selected_indices {
        let (path, dur, trim) = &clips[idx];
        if is_cancelled(cancel) {
            return Err("Cancelled.".to_string());
        }
        let d = dur
            .or_else(|| ffprobe.and_then(|fp| crate::ffmpeg::probe_video(fp, path).ok().map(|i| i.duration)))
            .unwrap_or(10.0);
        let (s, e) = match trim {
            Some((s, e)) if *e > *s => (*s, *e),
            _ => (0.0, (d - 0.1).max(0.1)),
        };
        let span = (e - s).max(0.1);
        // 4-12 samples per clip depending on length.
        let n = ((span / 2.0).ceil() as usize).clamp(4, 12);
        let mut best: Option<(f32, f64, RgbaImage)> = None;
        let samples = sample_candidates(ffmpeg, path, s, e, n, 3, cancel);
        if !samples.is_empty() {
            for (ts, img) in samples {
                let sc = action_score(&img);
                if best.as_ref().map(|b| sc > b.0).unwrap_or(true) {
                    best = Some((sc, ts, img));
                }
            }
        }
        let (ts, img) = match best {
            Some((_, ts, img)) => {
                let hi = crate::ffmpeg::grab_frame_png(ffmpeg, path, ts, Some(TILE_W))
                    .ok()
                    .and_then(|p| crate::thumbnail::decode_png_rgba(&p).ok())
                    .unwrap_or(img);
                (ts, hi)
            }
            None => {
                let ts = s + span * 0.5;
                match crate::ffmpeg::grab_frame_png(ffmpeg, path, ts, Some(TILE_W))
                    .ok()
                    .and_then(|p| crate::thumbnail::decode_png_rgba(&p).ok())
                {
                    Some(img) => (ts, img),
                    None => continue,
                }
            }
        };
        frames.push(img);
        candidates.push(path.clone());
        peak_times.push(ts);
        names.push(path.file_name().and_then(|s| s.to_str()).unwrap_or("clip").to_string());
    }
    if frames.len() < 2 {
        return Err("Need at least 2 included clips with readable frames.".to_string());
    }
    let sheet = build_contact_sheet_jpeg(&frames)?;
    let prompt = prompt_best_opener(frames.len(), &names, vibe);
    let text = generate(url, model, &prompt, &[&sheet], AI_TIMEOUT_SECS, cancel, PICK_OPTS)?;
    let pick = parse_pick(&text, frames.len())?;
    Ok(OpenerOutcome { candidates, best: pick.best, reason: pick.reason, peak_times })
}

// ---------------------------------------------------------------- AI clip ordering

/// Max clips ordered by the AI in one request (one numbered contact sheet).
pub const MAX_ORDER_CLIPS: usize = 12;

/// Ordering: low temperature for a stable, sensible sequence.
pub const ORDER_OPTS: GenOptions = GenOptions { temperature: 0.2, top_p: 0.9, seed: None };

/// Numbered contact sheet holding up to 12 tiles (3-4 columns).
pub fn build_contact_sheet_wide_jpeg(frames: &[RgbaImage]) -> Result<Vec<u8>, String> {
    let n = frames.len().clamp(1, MAX_ORDER_CLIPS) as u32;
    let cols = if n <= 2 { n } else if n <= 6 { 3 } else { 4 };
    let rows = (n + cols - 1) / cols;
    let w = cols * TILE_W + (cols + 1) * GAP;
    let h = rows * TILE_H + (rows + 1) * GAP;
    let mut sheet = RgbaImage::from_pixel(w, h, Rgba([18, 18, 22, 255]));
    for (i, f) in frames.iter().take(MAX_ORDER_CLIPS).enumerate() {
        let c = i as u32 % cols;
        let r = i as u32 / cols;
        let x = GAP + c * (TILE_W + GAP);
        let y = GAP + r * (TILE_H + GAP);
        let fitted = image::DynamicImage::ImageRgba8(f.clone())
            .resize(TILE_W, TILE_H, FilterType::Triangle)
            .to_rgba8();
        let ox = x + (TILE_W - fitted.width()) / 2;
        let oy = y + (TILE_H - fitted.height()) / 2;
        imageops::overlay(&mut sheet, &fitted, ox as i64, oy as i64);
        draw_badge(&mut sheet, x + 8, y + 8, i + 1);
    }
    encode_jpeg(&sheet, 85)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderResult {
    /// 0-based indices into the candidate list, in the new play order. Always a full permutation.
    pub order: Vec<usize>,
    pub reason: String,
    /// True if the model's answer had to be repaired (duplicates, missing or invalid indices).
    pub repaired: bool,
}

fn collect_numbers(v: &Value, out: &mut Vec<i64>) {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push(i);
            } else if let Some(f) = n.as_f64() {
                out.push(f.round() as i64);
            }
        }
        Value::String(s) => {
            for tok in s.split(|c: char| !c.is_ascii_digit()) {
                if let Ok(i) = tok.parse::<i64>() {
                    out.push(i);
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                collect_numbers(x, out);
            }
        }
        Value::Object(o) => {
            for k in ["clip", "index", "number", "n", "id"] {
                if let Some(x) = o.get(k) {
                    collect_numbers(x, out);
                    break;
                }
            }
        }
        _ => {}
    }
}

/// Parses {"order": [3, 1, 2], "reason": "..."} and repairs it into a safe permutation of
/// 0..count: duplicates and out-of-range indices are dropped, and any clip the model left out is
/// appended in its original order, so no clip is ever lost or duplicated.
pub fn parse_clip_order(text: &str, count: usize) -> Result<OrderResult, String> {
    let mut nums: Vec<i64> = Vec::new();
    let mut reason = String::new();
    if let Some(v) = extract_json_object(text) {
        for k in ["order", "ordering", "sequence", "clip_order", "orders"] {
            if let Some(x) = v.get(k) {
                collect_numbers(x, &mut nums);
                if !nums.is_empty() {
                    break;
                }
            }
        }
        reason = ["reason", "why", "explanation", "pacing"]
            .iter()
            .find_map(|k| v.get(*k).and_then(|r| r.as_str()).map(|s| s.trim().to_string()))
            .unwrap_or_default();
    }
    if nums.is_empty() {
        let lower = text.to_ascii_lowercase();
        if let Some(p) = lower.find("order") {
            let tail: String = lower[p + 5..].chars().take(200).collect();
            collect_numbers(&Value::String(tail), &mut nums);
        }
    }
    if nums.is_empty() {
        return Err(format!(
            "Couldn't read the AI's clip order from: {}",
            text.trim().chars().take(160).collect::<String>()
        ));
    }
    let mut order: Vec<usize> = Vec::new();
    let mut repaired = false;
    for n in nums {
        if n >= 1 && (n as usize) <= count {
            let idx = n as usize - 1;
            if !order.contains(&idx) {
                order.push(idx);
            } else {
                repaired = true;
            }
        } else {
            repaired = true;
        }
    }
    if order.is_empty() {
        return Err("The AI's clip order didn't match any clips.".to_string());
    }
    for i in 0..count {
        if !order.contains(&i) {
            order.push(i);
            repaired = true;
        }
    }
    Ok(OrderResult { order, reason: clean_reason(&reason), repaired })
}

pub fn prompt_order_clips(count: usize, infos: &[String], vibe: &str) -> String {
    let list = infos.join("\n");
    format!(
        "This image is a contact sheet of {count} numbered tiles (numbers 1 to {count} in the top-left corner of each tile). \
Each tile shows the most action-packed moment of one video clip that will be stitched into a single YouTube compilation, \
in the clips' current order. Clips:\n{list}\n\n\
Decide the best play order for a YouTube compilation with great pacing:\n\
- Position 1: a strong, immediate opening hook with eye-catching combat or action.\n\
- Middle: varied pacing and escalating intensity, avoid putting very similar moments back to back.\n\
- Final position: the biggest, most dramatic explosion or kill as the finale.\n\
Use every clip number from 1 to {count} exactly once.{} \
Reply with JSON only: {{\"order\": [<clip numbers in play order>], \"reason\": \"<one short sentence about the pacing, max 20 words>\"}}",
        vibe_clause(vibe)
    )
}

#[derive(Debug, Clone)]
pub struct OrderOutcome {
    /// Paths of the clips shown to the model (first MAX_ORDER_CLIPS included clips), in tile order.
    pub candidates: Vec<PathBuf>,
    /// 0-based indices into candidates, in the new play order (full permutation).
    pub order: Vec<usize>,
    pub reason: String,
    pub repaired: bool,
    pub raw: String,
}

// ---------------------------------------------------------------- Full-library batched + cached AI sorter

/// Number of clips scored per 2x2 contact sheet (larger, sharper tiles for small vision models).
pub const BATCH_SCORE_CLIPS: usize = 4;
pub(crate) const SCORE_TILE_W: u32 = 512;
pub(crate) const SCORE_TILE_H: u32 = 288;

/// Cached per-clip vision score from Ollama.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClipAiScore {
    pub action_score: f32,
    pub has_kill_or_explosion: bool,
    pub visual_clarity: f32,
    pub tag: String,
}

pub type AiScoreCache = HashMap<String, ClipAiScore>;

/// Default path for the persistent AI score cache (next to `clipfarm_config.json`).
pub fn ai_score_cache_path() -> PathBuf {
    crate::config::config_file_path()
        .parent()
        .map(|p| p.join("clipfarm_ai_cache.json"))
        .unwrap_or_else(|| PathBuf::from("clipfarm_ai_cache.json"))
}

/// Stable cache key incorporating canonical/raw path, file size, mtime, and Ollama model name.
pub fn ai_cache_key(clip_path: &Path, size: u64, mtime_secs: u64, model: &str) -> String {
    let path_str = std::fs::canonicalize(clip_path)
        .unwrap_or_else(|_| clip_path.to_path_buf())
        .to_string_lossy()
        .to_string();
    format!("{path_str}|{size}|{mtime_secs}|{}", model.trim())
}

/// Read file size and mtime (unix seconds) for cache invalidation.
pub fn clip_file_meta(clip_path: &Path) -> (u64, u64) {
    match std::fs::metadata(clip_path) {
        Ok(m) => {
            let size = m.len();
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (size, mtime)
        }
        Err(_) => (0, 0),
    }
}

pub fn load_ai_score_cache(path: &Path) -> AiScoreCache {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_ai_score_cache(path: &Path, cache: &AiScoreCache) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(cache).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| e.to_string())
}

/// Build a sharp 2x2 contact sheet (512x288 per tile, up to 4 clips) with crisp tile numbers 1..=4.
pub fn build_contact_sheet_scoring_jpeg(frames: &[RgbaImage]) -> Result<Vec<u8>, String> {
    let n = frames.len().clamp(1, BATCH_SCORE_CLIPS) as u32;
    let cols = if n <= 1 { 1 } else { 2 };
    let rows = (n + cols - 1) / cols;
    let w = cols * SCORE_TILE_W + (cols + 1) * GAP;
    let h = rows * SCORE_TILE_H + (rows + 1) * GAP;
    let mut sheet = RgbaImage::from_pixel(w, h, Rgba([18, 18, 22, 255]));
    for (i, f) in frames.iter().take(BATCH_SCORE_CLIPS).enumerate() {
        let c = i as u32 % cols;
        let r = i as u32 / cols;
        let x = GAP + c * (SCORE_TILE_W + GAP);
        let y = GAP + r * (SCORE_TILE_H + GAP);
        let fitted = image::DynamicImage::ImageRgba8(f.clone())
            .resize(SCORE_TILE_W, SCORE_TILE_H, FilterType::Triangle)
            .to_rgba8();
        let ox = x + (SCORE_TILE_W - fitted.width()) / 2;
        let oy = y + (SCORE_TILE_H - fitted.height()) / 2;
        imageops::overlay(&mut sheet, &fitted, ox as i64, oy as i64);
        draw_badge(&mut sheet, x + 10, y + 10, i + 1);
    }
    encode_jpeg(&sheet, 85)
}

/// Concise, reliable batch-scoring prompt for 1..=4 sharp tiles.
pub fn prompt_score_batch(count: usize, infos: &[String], vibe: &str) -> String {
    let list = infos.join("\n");
    format!(
        "This image is a contact sheet of {count} numbered gaming clips (numbers 1 to {count} in the top-left of each tile).\nClips:\n{list}\n\nRate each clip from 1 to 10 for a fast-paced highlight montage:\n- action (1-10): combat intensity, explosions, hits, speed, dramatic moments (10 = huge explosion/kill, 1 = idle/menu/empty)\n- boom (true/false): true if there is a visible kill, explosion, impact flash, or climactic moment\n- clarity (1-10): how crisp, readable, and visually striking the frame is as a highlight\n- tag: 2-4 words describing what happens (e.g. \"close-range kill\", \"ship explosion\", \"chase\", \"quiet flight\")\n{}Reply with JSON only in this exact shape: {{\"scores\": [{{\"clip\": 1, \"action\": 8, \"boom\": true, \"clarity\": 9, \"tag\": \"ship explosion\"}}]}}",
        vibe_clause(vibe)
    )
}

fn parse_one_score_obj(obj: &serde_json::Map<String, Value>) -> Option<(Option<usize>, ClipAiScore)> {
    let clip_idx = obj
        .get("clip")
        .or_else(|| obj.get("id"))
        .or_else(|| obj.get("tile"))
        .or_else(|| obj.get("index"))
        .and_then(|v| {
            v.as_u64()
                .map(|n| n as usize)
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<usize>().ok()))
        });
    let action = obj
        .get("action")
        .or_else(|| obj.get("action_score"))
        .or_else(|| obj.get("score"))
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })? as f32;
    let clarity = obj
        .get("clarity")
        .or_else(|| obj.get("visual_clarity"))
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .unwrap_or(action as f64) as f32;
    let boom = obj
        .get("boom")
        .or_else(|| obj.get("has_kill_or_explosion"))
        .or_else(|| obj.get("explosion"))
        .or_else(|| obj.get("kill"))
        .and_then(|v| {
            v.as_bool().or_else(|| {
                v.as_str().map(|s| {
                    let l = s.trim().to_ascii_lowercase();
                    l == "true" || l == "yes" || l == "1"
                })
            })
        })
        .unwrap_or(action >= 8.0);
    let tag = obj
        .get("tag")
        .or_else(|| obj.get("label"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(40)
        .collect::<String>();

    Some((
        clip_idx,
        ClipAiScore {
            action_score: action.clamp(1.0, 10.0),
            has_kill_or_explosion: boom,
            visual_clarity: clarity.clamp(1.0, 10.0),
            tag,
        },
    ))
}

/// Resiliently parse a batch-scoring response from Ollama (accepts either a bare JSON array
/// `[{"clip": 1, ...}]` or an object `{"scores": [...]}`, stripping markdown fences and `<think>` blocks).
pub fn parse_batch_scores(text: &str, batch_len: usize) -> Vec<Option<ClipAiScore>> {
    let mut out: Vec<Option<ClipAiScore>> = vec![None; batch_len];
    if batch_len == 0 {
        return out;
    }

    // Strip <think>...</think> if a reasoning model emits one
    let cleaned = if let Some(end) = text.rfind("</think>") {
        &text[end + "</think>".len()..]
    } else {
        text
    };
    let trimmed = cleaned.trim();

    // Try direct JSON parse first (array or object containing an array)
    let mut items: Vec<&serde_json::Map<String, Value>> = Vec::new();
    let parsed_val: Option<Value> = serde_json::from_str::<Value>(trimmed).ok().or_else(|| {
        // Try extracting [...] or {...}
        if let (Some(a), Some(b)) = (trimmed.find('['), trimmed.rfind(']')) {
            if b > a {
                if let Ok(v) = serde_json::from_str::<Value>(&trimmed[a..=b]) {
                    return Some(v);
                }
            }
        }
        extract_json_object(trimmed)
    });

    if let Some(ref val) = parsed_val {
        match val {
            Value::Array(arr) => {
                for v in arr {
                    if let Some(obj) = v.as_object() {
                        items.push(obj);
                    }
                }
            }
            Value::Object(map) => {
                // Look for an array field like "scores", "clips", "results", or first array value
                let arr_val = map
                    .get("scores")
                    .or_else(|| map.get("clips"))
                    .or_else(|| map.get("results"))
                    .or_else(|| map.values().find(|v| v.is_array()));
                if let Some(Value::Array(arr)) = arr_val {
                    for v in arr {
                        if let Some(obj) = v.as_object() {
                            items.push(obj);
                        }
                    }
                } else if map.contains_key("action") || map.contains_key("action_score") {
                    items.push(map);
                }
            }
            _ => {}
        }
    }

    for (pos, obj) in items.into_iter().enumerate() {
        if let Some((clip_num, score)) = parse_one_score_obj(obj) {
            let slot = match clip_num {
                Some(n) if (1..=batch_len).contains(&n) => n - 1,
                _ if pos < batch_len => pos,
                _ => continue,
            };
            if out[slot].is_none() {
                out[slot] = Some(score);
            }
        }
    }
    out
}

/// Fallback score derived from FFmpeg frame action_score when a tile or batch fails to parse.
pub fn fallback_score_from_ffmpeg(ffmpeg_action: f32, max_ffmpeg: f32) -> ClipAiScore {
    let norm = if max_ffmpeg > 1e-4 {
        (ffmpeg_action / max_ffmpeg).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let action = (2.0 + norm * 7.0).clamp(1.0, 10.0);
    ClipAiScore {
        action_score: action,
        has_kill_or_explosion: norm >= 0.78,
        visual_clarity: (4.0 + norm * 4.5).clamp(1.0, 10.0),
        tag: "motion peak".to_string(),
    }
}

/// Deterministic Montage Arc builder across ALL scored clips:
/// - Position 0: strongest hook / high-clarity action clip
/// - Final position: biggest explosion/kill finale clip
/// - Middle: high-energy waves alternating intense kills with breather/chase clips
/// Always returns a valid permutation of `0..scores.len()`.
pub fn build_montage_arc(scores: &[(ClipAiScore, f32)]) -> Vec<usize> {
    let n = scores.len();
    if n <= 1 {
        return (0..n).collect();
    }

    let max_ff = scores
        .iter()
        .map(|(_, ff)| *ff)
        .fold(0.0f32, f32::max)
        .max(1e-4);

    let composite = |idx: usize| -> f32 {
        let (ref ai, ff) = scores[idx];
        let ff_norm = (ff / max_ff).clamp(0.0, 1.0) * 10.0;
        let boom_bonus = if ai.has_kill_or_explosion { 1.5 } else { 0.0 };
        let ai_part = (ai.action_score * 0.65 + ai.visual_clarity * 0.20 + boom_bonus).min(11.5);
        ai_part * 0.75 + ff_norm * 0.25
    };

    let mut ranked: Vec<usize> = (0..n).collect();
    ranked.sort_by(|&a, &b| {
        composite(b)
            .total_cmp(&composite(a))
            .then_with(|| scores[b].0.has_kill_or_explosion.cmp(&scores[a].0.has_kill_or_explosion))
            .then_with(|| scores[b].0.visual_clarity.total_cmp(&scores[a].0.visual_clarity))
            .then_with(|| a.cmp(&b))
    });

    if n == 2 {
        return ranked;
    }

    // Position 0: strongest overall hook (high action + clarity).
    let hook = ranked[0];
    // Final position: biggest explosion/kill clip among the remaining clips (or #2 overall).
    let finale_pos = ranked[1..]
        .iter()
        .position(|&i| scores[i].0.has_kill_or_explosion)
        .map(|p| p + 1)
        .unwrap_or(1);
    let finale = ranked.remove(finale_pos);
    // Remove hook at index 0
    ranked.remove(0);

    // Remaining clips are sorted descending by energy.
    // Split into high-energy peaks and mid-energy breathers and interleave them into waves
    // that build energy toward the finale.
    let mid_split = ranked.len() / 2;
    let mut highs: Vec<usize> = ranked[..mid_split].to_vec();
    let mut mids: Vec<usize> = ranked[mid_split..].to_vec();
    // Reverse highs so the waves escalate toward the finale
    highs.reverse();
    // Reverse mids so slightly calmer breathers appear earlier
    mids.reverse();

    let mut out = Vec::with_capacity(n);
    out.push(hook);
    let max_len = highs.len().max(mids.len());
    for i in 0..max_len {
        if i < mids.len() {
            out.push(mids[i]);
        }
        if i < highs.len() {
            out.push(highs[i]);
        }
    }
    out.push(finale);
    out
}

/// Scores ALL included clips in 4-clip batches (2x2 sharp tiles) with persistent local caching,
/// live progress reporting, cancel support between batches, and deterministic montage arc ordering.
pub fn order_clips_with_progress<F>(
    ffmpeg: &Path,
    ffprobe: Option<&Path>,
    clips: &[(PathBuf, Option<f64>, Option<(f64, f64)>)],
    url: &str,
    model: &str,
    cancel: Option<&AtomicBool>,
    vibe: &str,
    cache_path: &Path,
    mut on_progress: F,
) -> Result<OrderOutcome, String>
where
    F: FnMut(&str),
{
    if clips.len() < 2 {
        return Err("Need at least 2 included clips.".to_string());
    }

    let total = clips.len();
    let mut cache = load_ai_score_cache(cache_path);
    let candidates: Vec<PathBuf> = clips.iter().map(|(p, _, _)| p.clone()).collect();
    let mut keys: Vec<String> = Vec::with_capacity(total);
    let mut scores: Vec<Option<ClipAiScore>> = vec![None; total];
    let mut ff_scores: Vec<f32> = vec![0.0; total];
    let mut uncached_indices: Vec<usize> = Vec::new();

    for (idx, (path, _, _)) in clips.iter().enumerate() {
        let (size, mtime) = clip_file_meta(path);
        let key = ai_cache_key(path, size, mtime, model);
        if let Some(cached) = cache.get(&key) {
            scores[idx] = Some(cached.clone());
        } else {
            uncached_indices.push(idx);
        }
        keys.push(key);
    }

    let cached_count = total - uncached_indices.len();
    let mut newly_scored = 0usize;
    let mut fallback_count = 0usize;
    let mut last_raw = String::new();

    if !uncached_indices.is_empty() {
        // Extract peak-action frames for uncached clips and score in batches of 4
        let mut batch_frames: Vec<RgbaImage> = Vec::with_capacity(BATCH_SCORE_CLIPS);
        let mut batch_infos: Vec<String> = Vec::with_capacity(BATCH_SCORE_CLIPS);
        let mut batch_indices: Vec<usize> = Vec::with_capacity(BATCH_SCORE_CLIPS);

        let flush_batch = |batch_indices: &mut Vec<usize>,
                           batch_frames: &mut Vec<RgbaImage>,
                           batch_infos: &mut Vec<String>,
                           scores: &mut [Option<ClipAiScore>],
                           ff_scores: &[f32],
                           cache: &mut AiScoreCache,
                           keys: &[String],
                           newly_scored: &mut usize,
                           fallback_count: &mut usize,
                           last_raw: &mut String,
                           on_progress: &mut F|
         -> Result<(), String> {
            if batch_indices.is_empty() {
                return Ok(());
            }
            if is_cancelled(cancel) {
                return Err("Cancelled.".to_string());
            }
            let done_so_far = cached_count + *newly_scored + *fallback_count;
            on_progress(&format!(
                "AI scoring clips: {done_so_far} / {total} ({cached_count} cached)..."
            ));
            let sheet = build_contact_sheet_scoring_jpeg(batch_frames)?;
            let prompt = prompt_score_batch(batch_frames.len(), batch_infos, vibe);
            let max_ff = ff_scores.iter().copied().fold(0.0f32, f32::max).max(1e-4);

            match generate_with_tokens(url, model, &prompt, &[&sheet], AI_TIMEOUT_SECS, cancel, ORDER_OPTS, SCORE_PREDICT_TOKENS) {
                Ok(text) => {
                    *last_raw = text.clone();
                    let parsed = parse_batch_scores(&text, batch_indices.len());
                    for (slot, &clip_idx) in batch_indices.iter().enumerate() {
                        if let Some(sc) = parsed.get(slot).and_then(|o| o.clone()) {
                            cache.insert(keys[clip_idx].clone(), sc.clone());
                            scores[clip_idx] = Some(sc);
                            *newly_scored += 1;
                        } else {
                            scores[clip_idx] =
                                Some(fallback_score_from_ffmpeg(ff_scores[clip_idx], max_ff));
                            *fallback_count += 1;
                        }
                    }
                    let _ = save_ai_score_cache(cache_path, cache);
                }
                Err(e) if e == "Cancelled." => return Err(e),
                Err(e) => {
                    // If the very first batch fails to reach Ollama at all, surface the error
                    // instead of silently falling back on every batch.
                    if *newly_scored == 0 && cached_count == 0 && batch_indices.len() == uncached_indices.len() {
                        return Err(e);
                    }
                    for &clip_idx in batch_indices.iter() {
                        scores[clip_idx] =
                            Some(fallback_score_from_ffmpeg(ff_scores[clip_idx], max_ff));
                        *fallback_count += 1;
                    }
                }
            }
            batch_indices.clear();
            batch_frames.clear();
            batch_infos.clear();
            Ok(())
        };

        for (pos, &clip_idx) in uncached_indices.iter().enumerate() {
            if is_cancelled(cancel) {
                return Err("Cancelled.".to_string());
            }
            let (path, dur, trim) = &clips[clip_idx];
            let done_so_far = cached_count + newly_scored + fallback_count;
            on_progress(&format!(
                "AI scoring clips: {done_so_far} / {total} ({cached_count} cached) — scanning frame {}/{}...",
                pos + 1,
                uncached_indices.len()
            ));

            let d = dur
                .or_else(|| ffprobe.and_then(|fp| crate::ffmpeg::probe_video(fp, path).ok().map(|i| i.duration)))
                .unwrap_or(10.0);
            let (s, e) = match trim {
                Some((s, e)) if *e > *s => (*s, *e),
                _ => (0.0, (d - 0.1).max(0.1)),
            };
            let span = (e - s).max(0.1);
            let n_samples = ((span / 2.5).ceil() as usize).clamp(3, 8);
            let mut best: Option<(f32, f64, RgbaImage)> = None;
            for (ts, img) in sample_candidates(ffmpeg, path, s, e, n_samples, 3, cancel) {
                let sc = action_score(&img);
                if best.as_ref().map(|b| sc > b.0).unwrap_or(true) {
                    best = Some((sc, ts, img));
                }
            }
            let (ff_sc, img) = match best {
                Some((sc, ts, img)) => {
                    let hi = crate::ffmpeg::grab_frame_png(ffmpeg, path, ts, Some(SCORE_TILE_W))
                        .ok()
                        .and_then(|p| crate::thumbnail::decode_png_rgba(&p).ok())
                        .unwrap_or(img);
                    (sc, hi)
                }
                None => {
                    let ts = s + span * 0.5;
                    let img = crate::ffmpeg::grab_frame_png(ffmpeg, path, ts, Some(SCORE_TILE_W))
                        .ok()
                        .and_then(|p| crate::thumbnail::decode_png_rgba(&p).ok())
                        .unwrap_or_else(|| RgbaImage::from_pixel(SCORE_TILE_W, SCORE_TILE_H, Rgba([0, 0, 0, 255])));
                    (action_score(&img), img)
                }
            };
            ff_scores[clip_idx] = ff_sc;
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("clip")
                .to_string();
            batch_infos.push(format!("{}: \"{}\" ({:.0}s)", batch_frames.len() + 1, name, span));
            batch_frames.push(img);
            batch_indices.push(clip_idx);

            if batch_frames.len() >= BATCH_SCORE_CLIPS {
                flush_batch(
                    &mut batch_indices,
                    &mut batch_frames,
                    &mut batch_infos,
                    &mut scores,
                    &ff_scores,
                    &mut cache,
                    &keys,
                    &mut newly_scored,
                    &mut fallback_count,
                    &mut last_raw,
                    &mut on_progress,
                )?;
            }
        }

        flush_batch(
            &mut batch_indices,
            &mut batch_frames,
            &mut batch_infos,
            &mut scores,
            &ff_scores,
            &mut cache,
            &keys,
            &mut newly_scored,
            &mut fallback_count,
            &mut last_raw,
            &mut on_progress,
        )?;
    }

    on_progress(&format!(
        "AI scoring clips: {total} / {total} ({cached_count} cached) — building montage arc..."
    ));

    let max_ff = ff_scores.iter().copied().fold(0.0f32, f32::max).max(1e-4);
    let combined: Vec<(ClipAiScore, f32)> = scores
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            (
                s.unwrap_or_else(|| fallback_score_from_ffmpeg(ff_scores[i], max_ff)),
                ff_scores[i],
            )
        })
        .collect();

    let order = build_montage_arc(&combined);
    let reason = if fallback_count > 0 {
        format!(
            "Ordered all {total} clips ({newly_scored} newly scored, {cached_count} cached, {fallback_count} motion fallback): strongest hook first, high-energy pacing, biggest explosion finale."
        )
    } else {
        format!(
            "Ordered all {total} clips ({newly_scored} newly scored, {cached_count} cached): strongest hook first, high-energy pacing, biggest explosion finale."
        )
    };

    Ok(OrderOutcome {
        candidates,
        order,
        reason,
        repaired: fallback_count > 0,
        raw: last_raw,
    })
}

/// Scores ALL included clips in 4-clip batches with persistent caching and builds a full montage arc.
pub fn order_clips(
    ffmpeg: &Path,
    ffprobe: Option<&Path>,
    clips: &[(PathBuf, Option<f64>, Option<(f64, f64)>)],
    url: &str,
    model: &str,
    cancel: Option<&AtomicBool>,
    vibe: &str,
) -> Result<OrderOutcome, String> {
    let cache_path = ai_score_cache_path();
    order_clips_with_progress(ffmpeg, ffprobe, clips, url, model, cancel, vibe, &cache_path, |_| {})
}

/// Applies a new order of candidate clips to the clip list. Only the list slots currently holding
/// those candidate clips are rewritten (in their current relative order), so excluded clips and
/// any included clips beyond the candidate set keep their positions.
pub fn apply_clip_order<T: Clone, F: Fn(&T) -> PathBuf>(
    items: &[T],
    key: F,
    candidates: &[PathBuf],
    order: &[usize],
) -> Vec<T> {
    let slots: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| candidates.contains(&key(it)))
        .map(|(i, _)| i)
        .collect();
    let mut out = items.to_vec();
    let mut k = 0usize;
    for &ci in order {
        let Some(cand) = candidates.get(ci) else { continue };
        let Some(src) = items.iter().find(|it| &key(it) == cand) else { continue };
        if let Some(&slot) = slots.get(k) {
            out[slot] = src.clone();
            k += 1;
        }
    }
    out
}

/// Prompt Ollama to pick and order the punchiest clips for a companion 9:16 YouTube Short
/// that feels distinct from the main video's 1..count order and fits within `max_secs`.
pub fn prompt_companion_short_order(
    count: usize,
    infos: &[String],
    max_secs: f64,
    game: &str,
    vibe: &str,
) -> String {
    let list = infos.join("\n");
    let game_clause = if game.trim().is_empty() {
        String::new()
    } else {
        format!(" Game: {}.", game.trim())
    };
    format!(
        "This image is a contact sheet of {count} numbered tiles (1 to {count}) from a gaming montage whose main 16:9 video plays in the order 1..{count}. Clips:\n{list}\n\nChoose a DIFFERENT, high-hook play order for a companion 9:16 YouTube Short (target <= {max_secs:.0}s total) that shares the same music track:\n- Position 1 MUST be the single most explosive/attention-grabbing hook clip (prefer NOT starting with clip 1 if another clip hooks harder).\n- Order the remaining clips for fast vertical Shorts pacing, distinct from the 1, 2, 3... main-video order.\n- Include every clip number from 1 to {count} in priority order (the exporter will stop cleanly at {max_secs:.0}s).{game_clause}{} \nReply with JSON only: {{\"order\": [<clip numbers in Shorts priority order>], \"reason\": \"<short pacing note, max 20 words>\"}}",
        vibe_clause(vibe)
    )
}

/// Ask Ollama to choose a distinct hook-first clip priority order for a companion 9:16 Short.
#[allow(clippy::too_many_arguments)]
pub fn order_companion_short_clips(
    ffmpeg: &Path,
    ffprobe: Option<&Path>,
    clips: &[(PathBuf, Option<f64>, Option<(f64, f64)>)],
    max_secs: f64,
    url: &str,
    model: &str,
    cancel: Option<&AtomicBool>,
    game: &str,
    vibe: &str,
) -> Result<OrderOutcome, String> {
    let mut frames = Vec::new();
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut infos = Vec::new();
    for (path, dur, trim) in clips.iter().take(MAX_ORDER_CLIPS) {
        if is_cancelled(cancel) {
            return Err("Cancelled.".to_string());
        }
        let d = dur
            .or_else(|| ffprobe.and_then(|fp| crate::ffmpeg::probe_video(fp, path).ok().map(|i| i.duration)))
            .unwrap_or(10.0);
        let (s, e) = match trim {
            Some((s, e)) if *e > *s => (*s, *e),
            _ => (0.0, (d - 0.1).max(0.1)),
        };
        let span = (e - s).max(0.1);
        let ts = s + span * 0.5;
        let img = crate::ffmpeg::grab_frame_png(ffmpeg, path, ts, Some(TILE_W))
            .ok()
            .and_then(|p| crate::thumbnail::decode_png_rgba(&p).ok())
            .unwrap_or_else(|| RgbaImage::from_pixel(TILE_W, TILE_H, Rgba([0, 0, 0, 255])));
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("clip").to_string();
        infos.push(format!("{}: \"{}\" ({:.0}s)", frames.len() + 1, name, span));
        frames.push(img);
        candidates.push(path.clone());
    }
    if frames.len() < 2 {
        return Err("Need at least 2 clips to reorder.".to_string());
    }
    let sheet = build_contact_sheet_wide_jpeg(&frames)?;
    let prompt = prompt_companion_short_order(frames.len(), &infos, max_secs, game, vibe);
    let text = generate(url, model, &prompt, &[&sheet], 45, cancel, ORDER_OPTS)?;
    let parsed = parse_clip_order(&text, frames.len())?;
    Ok(OrderOutcome {
        candidates,
        order: parsed.order,
        reason: parsed.reason,
        repaired: parsed.repaired,
        raw: text,
    })
}

// ---------------------------------------------------------------------------
// Local Ollama executable detection, user-triggered launch, & AI trim refinement
// ---------------------------------------------------------------------------

/// Locate the user's installed Ollama application/executable (Windows & Unix).
/// Never launches anything automatically — used only to decide whether to show
/// the "Start Ollama" button when Ollama is offline.
pub fn find_ollama_executable() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let candidates = [
                std::path::PathBuf::from(&local)
                    .join("Programs")
                    .join("Ollama")
                    .join("ollama app.exe"),
                std::path::PathBuf::from(&local)
                    .join("Programs")
                    .join("Ollama")
                    .join("ollama.exe"),
            ];
            for c in candidates {
                if c.is_file() {
                    return Some(c);
                }
            }
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            let c = std::path::PathBuf::from(pf).join("Ollama").join("ollama.exe");
            if c.is_file() {
                return Some(c);
            }
        }
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let c = dir.join("ollama.exe");
                if c.is_file() {
                    return Some(c);
                }
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let c = dir.join("ollama");
                if c.is_file() {
                    return Some(c);
                }
            }
        }
        None
    }
}

/// Explicitly launch the user's installed Ollama application (only called on button click).
pub fn launch_ollama_app() -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let exe = find_ollama_executable()
        .ok_or_else(|| "Ollama installation not found on this PC.".to_string())?;
    let name_lower = exe
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = std::process::Command::new(&exe);
        if name_lower == "ollama.exe" {
            cmd.arg("serve").creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
        } else {
            // "ollama app.exe" is the desktop tray app
            cmd.creation_flags(DETACHED_PROCESS);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to start Ollama: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new(&exe);
        if name_lower == "ollama" {
            cmd.arg("serve");
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to start Ollama: {e}"))?;
        Ok(())
    }
}

/// Optional AI-assisted dead-space trim refinement.
/// Samples frames near the heuristic `(start, end)` boundaries and asks Ollama if the
/// opening or ending still contains menus, loading screens, or idle dead air.
/// Falls back cleanly to `heuristic` if Ollama is offline, slow, or returns invalid JSON.
pub fn refine_trim_with_ai(
    ffmpeg: &std::path::Path,
    video_path: &std::path::Path,
    duration: f64,
    heuristic: (f64, f64),
    min_keep_secs: f64,
    ollama_url: &str,
    model: &str,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (f64, f64) {
    let (h_start, h_end) = heuristic;
    let span = (h_end - h_start).max(0.0);
    if duration < 3.0 || span < (min_keep_secs + 1.5) || is_cancelled(cancel) {
        return heuristic;
    }
    // Live quick probe before touching frames
    if list_models(ollama_url, 2).is_err() {
        return heuristic;
    }

    // Sample 4 frames across the heuristic range (near start, early, late, near end)
    let sample_times = [
        (h_start + 0.25).min(h_end - 0.1),
        (h_start + span * 0.18).min(h_end - 0.1),
        (h_start + span * 0.82).min(h_end - 0.1),
        (h_end - 0.25).max(h_start + 0.1),
    ];
    let mut frames = Vec::new();
    for &t in &sample_times {
        if let Ok(png) = crate::ffmpeg::grab_frame_png(ffmpeg, video_path, t, Some(320)) {
            if let Ok(img) = crate::thumbnail::decode_png_rgba(&png) {
                frames.push(img);
            }
        }
    }
    if frames.len() < 4 {
        return heuristic;
    }
    let Ok(jpeg) = build_contact_sheet_jpeg(&frames) else {
        return heuristic;
    };
    let prompt = format!(
        concat!(
            "You are trimming dead air from a game clip. The 4 numbered tiles show frames at ",
            "1={:.1}s (start), 2={:.1}s (early), 3={:.1}s (late), 4={:.1}s (end). ",
            "If tile 1 is a static menu, black screen, or idle pause, suggest trim_start_add_secs (0.0 to 3.0). ",
            "If tile 4 is a static menu, black screen, or post-action idle, suggest trim_end_sub_secs (0.0 to 3.0). ",
            "Reply ONLY with JSON: {{\"trim_start_add_secs\": 0.0, \"trim_end_sub_secs\": 0.0}}"
        ),
        sample_times[0], sample_times[1], sample_times[2], sample_times[3]
    );

    let img_slice: [&[u8]; 1] = [jpeg.as_slice()];
    let Ok(resp) = generate(ollama_url, model, &prompt, &img_slice, 20, cancel, GenOptions { temperature: 0.1, top_p: 0.9, seed: Some(42) }) else {
        return heuristic;
    };
    let Some(v) = extract_json_object(&resp) else {
        return heuristic;
    };
    let add_start = v
        .get("trim_start_add_secs")
        .and_then(|x| x.as_f64())
        .unwrap_or(0.0)
        .clamp(0.0, 3.0);
    let sub_end = v
        .get("trim_end_sub_secs")
        .and_then(|x| x.as_f64())
        .unwrap_or(0.0)
        .clamp(0.0, 3.0);

    let new_start = (h_start + add_start).clamp(0.0, duration);
    let new_end = (h_end - sub_end).clamp(0.0, duration);
    if new_end - new_start >= min_keep_secs.max(1.0) {
        (new_start, new_end)
    } else {
        heuristic
    }
}
