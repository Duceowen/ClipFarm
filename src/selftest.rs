use std::path::PathBuf;
use crate::audio::{detect_beats, detect_trim_range};
use crate::config::AppConfig;
use crate::ffmpeg::{detect_encoder, ffmpeg_version_line, grab_frame_png, probe_video, Tools};
use crate::library::{scan_compiled_videos, ALL_CLIPS_LABEL};
use crate::thumbnail::{
    decode_png_rgba, discover_fonts, render_thumbnail, save_thumbnail_jpg, ThumbParams,
    MAX_JPG_BYTES, OUT_H, OUT_W,
};

#[cfg(windows)]
fn attach_parent_console() {
    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

pub fn run_self_test() -> i32 {
    #[cfg(windows)]
    attach_parent_console();

    println!("=== ClipFarm --self-test ===");
    let mut failures = 0usize;

    // 1. Config & folders
    let cfg = AppConfig::load();
    println!("[INFO] clips_dir:   {}", cfg.clips_dir.display());
    println!("[INFO] output_dir:  {}", cfg.output_dir.display());
    println!("[INFO] archive_dir: {}", cfg.archive_dir.display());

    // 2. FFmpeg / ffprobe / encoder
    let tools = Tools::discover(
        cfg.ffmpeg_path.as_deref(),
        cfg.ffprobe_path.as_deref(),
        cfg.ffplay_path.as_deref(),
    );
    if let Some(ref ff) = tools.ffmpeg {
        let ver = ffmpeg_version_line(ff).unwrap_or_else(|| "unknown".to_string());
        println!("[PASS] ffmpeg:  {} ({ver})", ff.display());
        let enc = detect_encoder(ff);
        println!("[PASS] encoder: {} ({})", enc.name(), enc.display_label());
    } else {
        println!("[FAIL] ffmpeg not found");
        failures += 1;
    }
    if let Some(ref fp) = tools.ffprobe {
        println!("[PASS] ffprobe: {}", fp.display());
    } else {
        println!("[FAIL] ffprobe not found");
        failures += 1;
    }
    println!(
        "[INFO] ffplay:  {}",
        tools
            .ffplay
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "not found (optional)".to_string())
    );

    // 3. Fonts
    let fonts = discover_fonts();
    if fonts.is_empty() {
        println!("[FAIL] No system TrueType fonts discovered");
        failures += 1;
    } else {
        println!(
            "[PASS] fonts:   {} found (default: {} @ {})",
            fonts.len(),
            fonts[0].name,
            fonts[0].path.display()
        );
    }

    // 4. Compiled videos & clips scan
    let compiled = scan_compiled_videos(&cfg.output_dir);
    println!("[PASS] output_dir scan: {} compiled video(s)", compiled.len());
    for v in compiled.iter().take(5) {
        println!("       - {}", v.name);
    }
    let clips = crate::library::scan_clips_ex(&cfg.clips_dir, &cfg.output_dir, &cfg.archive_dir, Some(&cfg.music_dir), ALL_CLIPS_LABEL);
    println!("[PASS] clips_dir scan:  {} clip(s)", clips.len());

    // 5. Beat detector unit check (synthetic 120 BPM track)
    let sr = 22050u32;
    let secs = 12usize;
    let mut pcm = vec![0.0f32; sr as usize * secs];
    for beat_idx in 0..(secs * 2) {
        let start = (beat_idx as f64 * 0.5 * sr as f64) as usize;
        for k in 0..1200 {
            if start + k < pcm.len() {
                let env = (-(k as f32) / 300.0).exp();
                let t = k as f32 / sr as f32;
                pcm[start + k] = env * (2.0 * std::f32::consts::PI * 90.0 * t).sin();
            }
        }
    }
    let analysis = detect_beats(&pcm, sr);
    if (analysis.bpm - 120.0).abs() <= 4.0 && analysis.beats.len() >= 18 {
        println!(
            "[PASS] beat detector: {:.1} BPM, {} beats detected on 120 BPM synthetic track",
            analysis.bpm,
            analysis.beats.len()
        );
    } else {
        println!(
            "[FAIL] beat detector: got {:.1} BPM, {} beats (expected ~120 BPM, >=18 beats)",
            analysis.bpm,
            analysis.beats.len()
        );
        failures += 1;
    }

    // 6. Auto-trim unit check
    let trim_sr = 8000u32;
    let mut trim_pcm = vec![0.0005f32; trim_sr as usize * 10];
    for i in (trim_sr as usize * 3)..(trim_sr as usize * 7) {
        let t = i as f32 / trim_sr as f32;
        trim_pcm[i] = 0.6 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
    }
    let (ts, te) = detect_trim_range(&trim_pcm, trim_sr, 10.0, 0.5, 2.0);
    if ts >= 2.0 && ts <= 2.9 && te >= 7.1 && te <= 8.0 {
        println!("[PASS] auto-trim detector: 10.0s -> {ts:.2}s..{te:.2}s");
    } else {
        println!("[FAIL] auto-trim detector: unexpected range {ts:.2}s..{te:.2}s");
        failures += 1;
    }

    // 7. Real thumbnail render test (using temp dir so _compiled stays clean!)
    let sample_video = compiled
        .first()
        .map(|v| v.path.clone())
        .or_else(|| clips.first().map(|c| c.path.clone()));

    if let (Some(ff), Some(fp), Some(vid)) = (tools.ffmpeg.as_ref(), tools.ffprobe.as_ref(), sample_video) {
        match probe_video(fp, &vid) {
            Ok(info) => {
                let ts_grab = (info.duration * 0.25).max(0.5);
                match grab_frame_png(ff, &vid, ts_grab, None)
                    .and_then(|png| decode_png_rgba(&png))
                {
                    Ok(frame) => {
                        let params = ThumbParams {
                            top_text: "CLIPFARM SELF TEST".to_string(),
                            bottom_text: "1280X720 VERIFIED".to_string(),
                            font_path: fonts.first().map(|f| f.path.clone()),
                            ..ThumbParams::default()
                        };
                        let rendered = render_thumbnail(&frame, &params);
                        let tmp_dir = std::env::temp_dir().join("clipfarm_selftest");
                        match save_thumbnail_jpg(&rendered, &tmp_dir, "selftest") {
                            Ok((saved_path, bytes)) => {
                                let ok_dims = rendered.dimensions() == (OUT_W, OUT_H);
                                let ok_size = bytes > 10_000 && bytes <= MAX_JPG_BYTES;
                                let _ = std::fs::remove_file(&saved_path);
                                let _ = std::fs::remove_dir(&tmp_dir);
                                if ok_dims && ok_size {
                                    println!(
                                        "[PASS] thumbnail render from {}: {}x{}, {} bytes (temp cleaned)",
                                        vid.file_name().and_then(|s| s.to_str()).unwrap_or("video"),
                                        rendered.width(),
                                        rendered.height(),
                                        bytes
                                    );
                                } else {
                                    println!(
                                        "[FAIL] thumbnail render bad dims/size: {}x{}, {} bytes",
                                        rendered.width(),
                                        rendered.height(),
                                        bytes
                                    );
                                    failures += 1;
                                }
                            }
                            Err(e) => {
                                println!("[FAIL] thumbnail save: {e}");
                                failures += 1;
                            }
                        }
                    }
                    Err(e) => {
                        println!("[FAIL] frame grab: {e}");
                        failures += 1;
                    }
                }
            }
            Err(e) => {
                println!("[FAIL] probe_video: {e}");
                failures += 1;
            }
        }
    } else {
        println!("[INFO] thumbnail live video test skipped (no local video found)");
    }

    // 8. Music library scan + BPM cache
    println!("[INFO] music_dir:   {}", cfg.music_dir.display());
    let lib = crate::music::scan_library(&cfg.music_dir);
    let cache = crate::music::load_bpm_cache(&cfg.music_dir);
    println!(
        "[PASS] music library scan: {} track(s), {} cached BPM entr{}",
        lib.len(),
        cache.len(),
        if cache.len() == 1 { "y" } else { "ies" }
    );

    // 9. Live music search pool + instant client-side length filtering (non-fatal if offline)
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for q in ["metal", "synthwave"] {
        let t0 = std::time::Instant::now();
        match crate::music::search_music(q, &cancel) {
            Ok(outcome) => {
                let pool = &outcome.tracks;
                let secs = t0.elapsed().as_secs_f64();
                let safe_n = pool.iter().filter(|t| crate::music::license_youtube_safe(&t.license)).count();
                let short_n = pool.iter().filter(|t| t.duration < crate::music::MIN_USABLE_SECS).count();
                let mut by_src = std::collections::BTreeMap::new();
                for t in pool {
                    *by_src.entry(t.source.clone()).or_insert(0usize) += 1;
                }
                // YouTube-safe tracks must come before other CC tracks in the pool.
                let first_other = pool.iter().position(|t| !crate::music::license_youtube_safe(&t.license));
                let safe_first = first_other
                    .map(|p| pool[p..].iter().all(|t| !crate::music::license_youtube_safe(&t.license)))
                    .unwrap_or(true);
                println!(
                    "[{}] live search '{q}' pool: {} track(s) in {:.1}s | YouTube-safe: {safe_n} | other CC: {} | by source: {:?} | under 30s: {short_n} | safe-first: {safe_first} | raw: {} | IA items left for Fetch More: {}",
                    if !pool.is_empty() && short_n == 0 && safe_first { "PASS" } else { "FAIL" },
                    pool.len(),
                    secs,
                    pool.len() - safe_n,
                    by_src,
                    outcome.notes.join(" | "),
                    outcome.ia.remaining()
                );
                if pool.is_empty() || short_n > 0 || !safe_first {
                    failures += 1;
                }
                for (typed, expect) in [("190", 190.0), ("3:10", 190.0), ("240", 240.0), ("4:00", 240.0)] {
                    let target = match crate::music::parse_duration_input(typed) {
                        crate::music::DurationInput::Valid(v) => v,
                        _ => -1.0,
                    };
                    let tf = std::time::Instant::now();
                    let mut line = format!("       length '{typed}' -> {:.0}s:", target);
                    for mode in crate::music::LengthMode::ALL {
                        let idx = crate::music::live_filter(pool, crate::music::LicenseFilter::YoutubeSafe, Some(target), mode, "");
                        let head: Vec<String> = idx
                            .iter()
                            .take(3)
                            .map(|&i| crate::music::fmt_mss(pool[i].duration))
                            .collect();
                        line.push_str(&format!(" | {}: {} [{}]", mode.label(), idx.len(), head.join(", ")));
                    }
                    let all_cc = crate::music::live_filter(pool, crate::music::LicenseFilter::AllCc, Some(target), crate::music::LengthMode::AtLeastClosest, "").len();
                    let cc0 = crate::music::live_filter(pool, crate::music::LicenseFilter::Cc0PublicDomain, Some(target), crate::music::LengthMode::AtLeastClosest, "").len();
                    line.push_str(&format!(" | All CC: {all_cc} | CC0 only: {cc0} | filter time {:.3} ms", tf.elapsed().as_secs_f64() * 1000.0));
                    println!("{line}");
                    if (target - expect).abs() > 0.01 {
                        println!("[FAIL] parse '{typed}'");
                        failures += 1;
                    }
                }
                if q == "metal" && outcome.ia.remaining() > 0 {
                    let tm = std::time::Instant::now();
                    let more = crate::music::fetch_more_ia(&outcome.ia, pool, &cancel);
                    println!(
                        "[PASS] Fetch More from Web for 'metal': +{} track(s) -> {} loaded in {:.1}s | IA items left: {}",
                        more.added,
                        more.tracks.len(),
                        tm.elapsed().as_secs_f64(),
                        more.ia.remaining()
                    );
                }
            }
            Err(e) => println!("[WARN] live music search '{q}' skipped/failed (offline?): {e}"),
        }
    }

    // 10. Optional local AI (Ollama) — non-fatal, never fails the self-test
    println!(
        "[INFO] local AI:    ai_enabled={} url={} model={}",
        cfg.ai_enabled, cfg.ollama_url, cfg.ollama_model
    );
    match crate::ollama::list_models(&cfg.ollama_url, 2) {
        Ok(models) => println!(
            "[PASS] Ollama detected at {} — installed model(s): {}",
            cfg.ollama_url,
            if models.is_empty() { "(none)".to_string() } else { models.join(", ") }
        ),
        Err(e) => println!("[INFO] Ollama not detected (optional, AI features stay off): {e}"),
    }

    if failures == 0 {
        println!("=== ALL SELF-TESTS PASSED ===");
        0
    } else {
        println!("=== {failures} SELF-TEST(S) FAILED ===");
        1
    }
}


/// Live end-to-end vision test against Ollama using a real frame from the output folder.
pub fn run_self_test_ai() -> i32 {
    #[cfg(windows)]
    attach_parent_console();

    println!("=== ClipFarm --self-test-ai ===");
    let cfg = AppConfig::load();
    let model = match crate::ollama::list_models(&cfg.ollama_url, 3) {
        Ok(models) => {
            println!("[PASS] Ollama detected at {}: {}", cfg.ollama_url, models.join(", "));
            let m = crate::ollama::resolve_model(&cfg.ollama_model, &models);
            if !models.is_empty() && !models.contains(&m) {
                println!("[FAIL] model '{m}' is not installed");
                return 1;
            }
            m
        }
        Err(e) => {
            println!("[FAIL] Ollama not reachable at {}: {e}", cfg.ollama_url);
            return 1;
        }
    };
    println!("[INFO] using model: {model}");
    let vibe_override = std::env::args().find_map(|a| a.strip_prefix("--vibe=").map(|s| s.to_string()));
    let vibe = vibe_override.unwrap_or_else(|| cfg.ai_vibe_hint.clone());
    println!("[INFO] vibe hint: {}", if vibe.trim().is_empty() { "(none)".to_string() } else { vibe.clone() });

    let tools = Tools::discover(cfg.ffmpeg_path.as_deref(), cfg.ffprobe_path.as_deref(), cfg.ffplay_path.as_deref());
    let (Some(ff), Some(fp)) = (tools.ffmpeg.clone(), tools.ffprobe.clone()) else {
        println!("[FAIL] ffmpeg/ffprobe not found");
        return 1;
    };
    let mut vids: Vec<std::path::PathBuf> = scan_compiled_videos(&cfg.output_dir).into_iter().map(|v| v.path).collect();
    // An optional CLI arg can name any video; otherwise the first compiled video is used.
    let arg_video = std::env::args().skip(1).find(|a| !a.starts_with("--")).map(std::path::PathBuf::from);
    let suggest_runs: usize = std::env::args().find_map(|a| a.strip_prefix("--suggest-runs=").and_then(|s| s.parse().ok())).unwrap_or(1);
    if let Some(av) = arg_video.filter(|p| p.is_file()) {
        vids.retain(|v| v != &av);
        vids.insert(0, av);
    }
    if vids.is_empty() {
        vids = crate::library::scan_clips_ex(&cfg.clips_dir, &cfg.output_dir, &cfg.archive_dir, Some(&cfg.music_dir), crate::library::ALL_CLIPS_LABEL)
            .into_iter()
            .map(|c| c.path)
            .collect();
    }
    let Some(video) = vids.first().cloned() else {
        println!("[FAIL] no video found in output or clips folder");
        return 1;
    };
    let info = match probe_video(&fp, &video) {
        Ok(i) => i,
        Err(e) => {
            println!("[FAIL] probe_video: {e}");
            return 1;
        }
    };
    println!("[INFO] video: {} ({:.1}s, {}x{})", video.display(), info.duration, info.width, info.height);
    let mut failures = 0;

    // 1. AI Pick Best Frame (contact sheet -> one vision call)
    let mut best_ts: Option<f64> = None;
    let t0 = std::time::Instant::now();
    match crate::ollama::pick_best_frame(&ff, &video, info.duration, &cfg.ollama_url, &model, None, &vibe) {
        Ok(out) => {
            best_ts = Some(out.timestamp);
            println!(
            "[PASS] AI Pick Best Frame: tile #{} at {:.1}s in {:.1}s | scanned {} candidates | peak tiles: {} | reason: {} | raw: {}",
            out.best,
            out.timestamp,
            t0.elapsed().as_secs_f64(),
            out.scanned,
            out.candidates.iter().map(|t| format!("{t:.1}s")).collect::<Vec<_>>().join(", "),
            out.reason,
            out.raw.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        }
        Err(e) => {
            println!("[FAIL] AI Pick Best Frame: {e}");
            failures += 1;
        }
    }

    // 2. AI Suggest Text & Title on a frame
    let ts = best_ts.unwrap_or(info.duration * 0.5);
    println!("[INFO] suggesting text for the frame at {ts:.1}s");
    match grab_frame_png(&ff, &video, ts, None).and_then(|p| decode_png_rgba(&p)) {
        Ok(frame) => {
            let name = video.file_name().and_then(|s| s.to_str()).unwrap_or("video").to_string();
            for run in 1..=suggest_runs.max(1) {
            if suggest_runs > 1 { println!("[INFO] suggest run {run}/{suggest_runs}"); }
            let t0 = std::time::Instant::now();
            match crate::ollama::suggest_text(&frame, &name, &cfg.ollama_url, &model, None, &vibe) {
                Ok((s, raw)) => println!(
                    "[PASS] AI Suggest Text & Title in {:.1}s | lines: {:?} | title: {} | tags ({} chars): {} | raw: {}",
                    t0.elapsed().as_secs_f64(),
                    s.thumb_lines,
                    s.title,
                    s.tags.chars().count(),
                    s.tags,
                    raw.split_whitespace().collect::<Vec<_>>().join(" ")
                ),
                Err(e) => {
                    println!("[FAIL] AI Suggest Text & Title: {e}");
                    failures += 1;
                }
            }
            }
        }
        Err(e) => {
            println!("[FAIL] frame grab: {e}");
            failures += 1;
        }
    }

    // 3. AI Pick Opener Hook across up to 8 videos/clips as stand-in clips
    let mut pool = vids.clone();
    if pool.len() < 2 {
        let clips = crate::library::scan_clips_ex(&cfg.clips_dir, &cfg.output_dir, &cfg.archive_dir, Some(&cfg.music_dir), crate::library::ALL_CLIPS_LABEL);
        for c in clips {
            if !pool.contains(&c.path) {
                pool.push(c.path);
            }
        }
    }
    if pool.len() >= 2 {
        let inputs: Vec<(std::path::PathBuf, Option<f64>, Option<(f64, f64)>)> =
            pool.iter().take(8).map(|p| (p.clone(), None, None)).collect();
        let t0 = std::time::Instant::now();
        match crate::ollama::pick_opener(&ff, Some(&fp), &inputs, &cfg.ollama_url, &model, None, &vibe) {
            Ok(out) => println!(
                "[PASS] AI Pick Opener Hook: tile #{} of {} ({}) in {:.1}s | peak frames: {} | reason: {}",
                out.best,
                out.candidates.len(),
                out.candidates[out.best - 1].file_name().and_then(|s| s.to_str()).unwrap_or("?"),
                t0.elapsed().as_secs_f64(),
                out.candidates.iter().zip(out.peak_times.iter()).map(|(p, t)| format!("{}@{t:.1}s", p.file_name().and_then(|s| s.to_str()).unwrap_or("?"))).collect::<Vec<_>>().join(", "),
                out.reason
            ),
            Err(e) => {
                println!("[FAIL] AI Pick Opener Hook: {e}");
                failures += 1;
            }
        }
    } else {
        println!("[INFO] opener test skipped (fewer than 2 videos)");
    }

    // 4. AI Order Clips
    if pool.len() >= 2 {
        let mut inputs: Vec<(std::path::PathBuf, Option<f64>, Option<(f64, f64)>)> =
            pool.iter().take(crate::ollama::MAX_ORDER_CLIPS).map(|p| (p.clone(), None, None)).collect();
        // Add raw clips so the ordering has more than the compiled videos to work with.
        for c in crate::library::scan_clips_ex(&cfg.clips_dir, &cfg.output_dir, &cfg.archive_dir, Some(&cfg.music_dir), crate::library::ALL_CLIPS_LABEL) {
            if inputs.len() >= 6 {
                break;
            }
            if !inputs.iter().any(|(p, _, _)| p == &c.path) {
                inputs.push((c.path, c.duration, None));
            }
        }
        let t0 = std::time::Instant::now();
        match crate::ollama::order_clips(&ff, Some(&fp), &inputs, &cfg.ollama_url, &model, None, &vibe) {
            Ok(out) => {
                let names: Vec<String> = out.candidates.iter().map(|p| p.file_name().and_then(|s| s.to_str()).unwrap_or("?").to_string()).collect();
                let mut sorted = out.order.clone();
                sorted.sort();
                let valid = sorted == (0..out.candidates.len()).collect::<Vec<_>>();
                println!(
                    "[{}] AI Order Clips in {:.1}s | tiles: {} | order: {} | permutation valid: {} | repaired: {} | reason: {} | raw: {}",
                    if valid { "PASS" } else { "FAIL" },
                    t0.elapsed().as_secs_f64(),
                    names.iter().enumerate().map(|(i, n)| format!("{}={}", i + 1, n)).collect::<Vec<_>>().join(", "),
                    out.order.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(" > "),
                    valid,
                    out.repaired,
                    out.reason,
                    out.raw.split_whitespace().collect::<Vec<_>>().join(" ")
                );
                println!(
                    "[INFO] resulting sequence: {}",
                    out.order.iter().map(|&i| names[i].clone()).collect::<Vec<_>>().join("  ->  ")
                );
                if !valid {
                    failures += 1;
                }
            }
            Err(e) => {
                println!("[FAIL] AI Order Clips: {e}");
                failures += 1;
            }
        }
    }

    if failures == 0 {
        println!("=== AI SELF-TEST PASSED ===");
        0
    } else {
        println!("=== {failures} AI SELF-TEST(S) FAILED ===");
        1
    }
}

/// Scans the first compiled video in the output folder and exports a 9:16 Short to temp.
/// Uses no hardcoded filenames; cleans up its temp output afterwards.
pub fn run_self_test_shorts() -> i32 {
    #[cfg(windows)]
    attach_parent_console();

    println!("=== ClipFarm --self-test-shorts ===");
    let mut failures = 0usize;
    let cfg = AppConfig::load();
    println!("[INFO] output_dir: {}", cfg.output_dir.display());
    let tools = Tools::discover(
        cfg.ffmpeg_path.as_deref(),
        cfg.ffprobe_path.as_deref(),
        cfg.ffplay_path.as_deref(),
    );
    let (Some(ff), Some(fp)) = (tools.ffmpeg.clone(), tools.ffprobe.clone()) else {
        println!("[FAIL] ffmpeg/ffprobe not found");
        return 1;
    };
    let ver = ffmpeg_version_line(&ff).unwrap_or_else(|| "unknown".to_string());
    println!("[INFO] ffmpeg: {} ({ver})", ff.display());
    let encoder = detect_encoder(&ff);
    let encoder = EncoderKindChoice(&cfg, encoder);
    println!("[INFO] encoder: {} ({})", encoder.name(), encoder.display_label());

    let compiled = scan_compiled_videos(&cfg.output_dir);
    let Some(first) = compiled.first() else {
        println!("[FAIL] no compiled videos in output_dir");
        return 1;
    };
    println!("[INFO] source: {} ({} compiled video(s) found)", first.name, compiled.len());

    let scan = match crate::shorts::scan_video(&ff, &fp, &first.path, None) {
        Ok(s) => s,
        Err(e) => {
            println!("[FAIL] scan: {e}");
            return 1;
        }
    };
    println!(
        "[PASS] scan: {:.2}s, source {:.1}s {}x{}, audio={}, {} audio bins, {} visual samples, {} highlight(s)",
        scan.scan_secs,
        scan.duration,
        scan.width,
        scan.height,
        scan.has_audio,
        scan.audio_bins,
        scan.visual_samples,
        scan.highlights.len()
    );

    let tmp = std::env::temp_dir().join(format!("clipfarm_shorts_selftest_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);

    for (mode, label) in [
        (crate::shorts::FramingMode::CenterCrop, "center crop"),
        (crate::shorts::FramingMode::BlurredBackground, "blurred background"),
    ] {
        let mut list = scan.highlights.clone();
        crate::shorts::fit_to_budget(&mut list, crate::shorts::DEFAULT_MAX_SECS, crate::config::TransitionPreset::InstantCut);
        crate::shorts::apply_order(&mut list, crate::shorts::OrderMode::HookFirst);
        let segments: Vec<crate::shorts::ShortSegment> = list
            .iter()
            .filter(|h| h.included)
            .map(|h| crate::shorts::ShortSegment { start: h.start, end: h.end })
            .collect();
        let planned = crate::shorts::included_total(&list, crate::config::TransitionPreset::InstantCut);
        if segments.is_empty() || planned > crate::shorts::DEFAULT_MAX_SECS + 0.05 {
            println!("[FAIL] {label}: {} segment(s), planned {:.1}s", segments.len(), planned);
            failures += 1;
            continue;
        }
        println!(
            "[PASS] {label}: {} highlight(s) selected, planned {:.1}s (<= 120s)",
            segments.len(),
            planned
        );
        for h in list.iter().filter(|h| h.included) {
            println!(
                "       - {:.1}s..{:.1}s peak {:.1}s {} score {:.2}",
                h.start,
                h.end,
                h.peak,
                h.kind.label(),
                h.score
            );
        }
        let info = match probe_video(&fp, &first.path) {
            Ok(i) => i,
            Err(e) => {
                println!("[FAIL] probe: {e}");
                failures += 1;
                continue;
            }
        };
        let job = crate::shorts::ShortJob {
            ffmpeg: ff.clone(),
            source: first.path.clone(),
            info,
            segments,
            output_dir: tmp.clone(),
            framing: mode,
            pan: 0.0,
            transition: crate::config::TransitionPreset::InstantCut,
            keep_game_audio: true,
            game_audio_volume: 1.0,
            music_path: None,
            music_volume: 0.35,
            audio_normalize_enabled: true,
            encoder,
        };
        let ctl = crate::shorts::JobControl::new();
        let t0 = std::time::Instant::now();
        match crate::shorts::export_short(&job, &ctl, |_p, _m| {}) {
            Ok(out) => {
                let secs = t0.elapsed().as_secs_f64();
                match probe_video(&fp, &out) {
                    Ok(o) if o.width == 1080 && o.height == 1920 && o.duration <= 120.5 => {
                        println!(
                            "[PASS] {label} export: {}x{}, {:.1}s, audio={}, {:.1}s encode, {}",
                            o.width,
                            o.height,
                            o.duration,
                            o.has_audio,
                            secs,
                            out.file_name().and_then(|s| s.to_str()).unwrap_or("short.mp4")
                        );
                    }
                    Ok(o) => {
                        println!("[FAIL] {label} export: {}x{}, {:.1}s", o.width, o.height, o.duration);
                        failures += 1;
                    }
                    Err(e) => {
                        println!("[FAIL] {label} probe output: {e}");
                        failures += 1;
                    }
                }
                let _ = std::fs::remove_file(&out);
            }
            Err(e) => {
                println!("[FAIL] {label} export: {e}");
                failures += 1;
            }
        }
    }
    // Regression: game audio OFF + background music + Quick Fade across several highlights.
    {
        let label = "music only + quick fade";
        let music = std::fs::read_dir(&cfg.music_dir)
            .ok()
            .and_then(|rd| {
                let mut files: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| crate::music::is_audio_file(p))
                    .collect();
                files.sort();
                files.into_iter().next()
            });
        let mut list = scan.highlights.clone();
        crate::shorts::fit_to_budget(&mut list, crate::shorts::DEFAULT_MAX_SECS, crate::config::TransitionPreset::QuickFade);
        crate::shorts::apply_order(&mut list, crate::shorts::OrderMode::HookFirst);
        let segments: Vec<crate::shorts::ShortSegment> = list
            .iter()
            .filter(|h| h.included)
            .map(|h| crate::shorts::ShortSegment { start: h.start, end: h.end })
            .collect();
        match (music, probe_video(&fp, &first.path)) {
            (Some(music), Ok(info)) if segments.len() >= 2 => {
                println!(
                    "[INFO] {label}: {} highlight(s), music track from music folder",
                    segments.len()
                );
                let job = crate::shorts::ShortJob {
                    ffmpeg: ff.clone(),
                    source: first.path.clone(),
                    info,
                    segments,
                    output_dir: tmp.clone(),
                    framing: crate::shorts::FramingMode::CenterCrop,
                    pan: 0.0,
                    transition: crate::config::TransitionPreset::QuickFade,
                    keep_game_audio: false,
                    game_audio_volume: 1.0,
                    music_path: Some(music),
                    music_volume: 0.85,
                    audio_normalize_enabled: true,
                    encoder,
                };
                let ctl = crate::shorts::JobControl::new();
                let t0 = std::time::Instant::now();
                match crate::shorts::export_short(&job, &ctl, |_p, _m| {}) {
                    Ok(out) => {
                        match probe_video(&fp, &out) {
                            Ok(o) if o.width == 1080 && o.height == 1920 && o.has_audio => println!(
                                "[PASS] {label} export: {}x{}, {:.1}s, audio={}, {:.1}s encode",
                                o.width, o.height, o.duration, o.has_audio, t0.elapsed().as_secs_f64()
                            ),
                            Ok(o) => {
                                println!("[FAIL] {label} export: {}x{}, audio={}", o.width, o.height, o.has_audio);
                                failures += 1;
                            }
                            Err(e) => {
                                println!("[FAIL] {label} probe output: {e}");
                                failures += 1;
                            }
                        }
                        let _ = std::fs::remove_file(&out);
                    }
                    Err(e) => {
                        println!("[FAIL] {label} export: {e}");
                        failures += 1;
                    }
                }
            }
            (None, _) => println!("[INFO] {label}: skipped (no music tracks in music folder)"),
            _ => {
                println!("[FAIL] {label}: fewer than 2 highlights or probe failed");
                failures += 1;
            }
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    if failures == 0 {
        println!("=== shorts self-test PASSED ===");
        0
    } else {
        println!("=== shorts self-test FAILED ({failures}) ===");
        1
    }
}

#[allow(non_snake_case)]
fn EncoderKindChoice(cfg: &AppConfig, detected: crate::ffmpeg::EncoderKind) -> crate::ffmpeg::EncoderKind {
    crate::ffmpeg::EncoderKind::from_choice(cfg.encoder_choice, detected)
}
