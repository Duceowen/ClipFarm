#[cfg(test)]
mod tests {
    use crate::audio::{detect_beats, detect_trim_range, snap_clips_to_beats};
    use crate::config::{OutputPreset, TransitionPreset};
    use crate::ffmpeg::{cmd_no_window, find_tool, probe_video, EncoderKind};
    use crate::stitch::{run_stitch, ClipSegment, StitchJob};
    use crate::thumbnail::{
        discover_fonts, render_thumbnail, save_thumbnail_jpg, ThumbParams, MAX_JPG_BYTES, OUT_H,
        OUT_W,
    };
    use image::{Rgba, RgbaImage};
    use std::path::PathBuf;

    #[test]
    fn test_beat_detector_120_bpm() {
        let sr = 22050u32;
        let secs = 16usize;
        let mut pcm = vec![0.0f32; sr as usize * secs];
        // Synthetic kick drum every 0.5s (= 120 BPM)
        for beat_idx in 0..(secs * 2) {
            let start = (beat_idx as f64 * 0.5 * sr as f64) as usize;
            for k in 0..1400 {
                if start + k < pcm.len() {
                    let env = (-(k as f32) / 320.0).exp();
                    let t = k as f32 / sr as f32;
                    pcm[start + k] = env * (2.0 * std::f32::consts::PI * 85.0 * t).sin();
                }
            }
        }
        let analysis = detect_beats(&pcm, sr);
        assert!(
            (analysis.bpm - 120.0).abs() <= 3.0,
            "Expected ~120 BPM, got {:.2}",
            analysis.bpm
        );
        assert!(
            analysis.beats.len() >= 26,
            "Expected >= 26 beats in 16s at 120 BPM, got {}",
            analysis.beats.len()
        );

        // Also test snapping clip cuts to beats
        let snapped = snap_clips_to_beats(&[(0.0, 4.18, 5.0), (0.0, 3.85, 5.0)], 0.4, &analysis.beats, 2.0);
        assert_eq!(snapped.len(), 2);
        assert!(snapped[0].1 - snapped[0].0 >= 2.0);
    }

    #[test]
    fn test_auto_trim_dead_areas() {
        let sr = 8000u32;
        let total_secs = 12usize;
        let mut pcm = vec![0.0004f32; sr as usize * total_secs];
        // Active gameplay audio from 3.0s to 8.0s
        for i in (sr as usize * 3)..(sr as usize * 8) {
            let t = i as f32 / sr as f32;
            pcm[i] = 0.55 * (2.0 * std::f32::consts::PI * 330.0 * t).sin();
        }
        let (start, end) = detect_trim_range(&pcm, sr, total_secs as f64, 0.5, 2.0);
        assert!(
            (2.2..=2.8).contains(&start),
            "Expected start near 2.5s, got {start:.2}"
        );
        assert!(
            (8.2..=8.8).contains(&end),
            "Expected end near 8.5s, got {end:.2}"
        );
    }

    #[test]
    fn test_thumbnail_render_1280x720() {
        // Synthetic ultrawide 3440x1440 gradient frame
        let mut src = RgbaImage::new(3440, 1440);
        for (x, y, p) in src.enumerate_pixels_mut() {
            *p = Rgba([
                ((x * 255) / 3440) as u8,
                ((y * 255) / 1440) as u8,
                90,
                255,
            ]);
        }
        let fonts = discover_fonts();
        let params = ThumbParams {
            top_text: "EPIC VICTORY".to_string(),
            bottom_text: "TEST THUMBNAIL".to_string(),
            all_caps: true,
            font_path: fonts.first().map(|f| f.path.clone()),
            top_size: 112.0,
            bottom_size: 84.0,
            color_rgb: [255, 113, 0],
            outline_px: 8,
            auto_enhance: true,
            crop_pan: 0.5,
            aspect: crate::thumbnail::ThumbAspect::Landscape16x9,
        };
        let rendered = render_thumbnail(&src, &params);
        assert_eq!(rendered.dimensions(), (OUT_W, OUT_H));

        let tmp_dir = std::env::temp_dir().join("clipfarm_unit_thumb");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let (saved, bytes) = save_thumbnail_jpg(&rendered, &tmp_dir, "unit_test").unwrap();
        assert!(saved.is_file());
        assert!(bytes > 5_000 && bytes <= MAX_JPG_BYTES);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_thumbnail_save_path_and_listing() {
        // Regression: saving a thumbnail must create a real 1280x720 JPG in the
        // configured output folder (collision-safe), be listable by the My Videos
        // "Saved Thumbnails" scan, and "Save As" must write to an exact path.
        let tmp = std::env::temp_dir().join(format!("clipfarm_unit_save_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let out_dir = tmp.join("_compiled"); // does not exist yet: save must create it

        let mut src = RgbaImage::new(3440, 1440);
        for (x, y, p) in src.enumerate_pixels_mut() {
            *p = Rgba([((x * 255) / 3440) as u8, ((y * 255) / 1440) as u8, 120, 255]);
        }
        let fonts = discover_fonts();
        let params = ThumbParams {
            top_text: "SAVE PATH TEST".to_string(),
            font_path: fonts.first().map(|f| f.path.clone()),
            ..ThumbParams::default()
        };
        let rendered = render_thumbnail(&src, &params);

        let stem = "Squad Wipe Highlights";
        let (p1, b1) = save_thumbnail_jpg(&rendered, &out_dir, stem).expect("first save failed");
        let (p2, _) = save_thumbnail_jpg(&rendered, &out_dir, stem).expect("second save failed");
        assert_eq!(p1, out_dir.join("Squad Wipe Highlights_thumb.jpg"));
        assert_eq!(p2, out_dir.join("Squad Wipe Highlights_thumb_1.jpg"));
        for p in [&p1, &p2] {
            assert!(p.is_file(), "{} not on disk", p.display());
            let decoded = image::open(p).expect("saved jpg does not decode");
            assert_eq!((decoded.width(), decoded.height()), (OUT_W, OUT_H));
        }
        assert!(b1 > 5_000 && b1 <= MAX_JPG_BYTES);

        let listed = crate::library::scan_saved_thumbnails(&out_dir);
        assert_eq!(listed.len(), 2, "saved thumbnails should be listed");

        let custom = tmp.join("elsewhere").join("custom name.jpg");
        let bytes = crate::thumbnail::save_thumbnail_jpg_to(&rendered, &custom).expect("save as failed");
        assert!(custom.is_file());
        assert_eq!(std::fs::metadata(&custom).unwrap().len(), bytes);
        assert!(!custom.with_extension("jpg.part").exists(), "temp .part file left behind");

        // Unwritable destination reports an error instead of failing silently.
        let bad = p1.join("cannot").join("x.jpg");
        assert!(crate::thumbnail::save_thumbnail_jpg_to(&rendered, &bad).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_music_api_parsing_filters_and_credits() {
        use crate::music::*;
        let ov = r#"{
          "result_count": 4, "page_count": 1, "page": 1,
          "results": [
            {"id":"a1","title":"Night Drive","creator":"La Machine","duration":208000,"license":"by","license_version":"4.0","url":"https://example.org/a1.mp3","foreign_landing_url":"https://example.org/a1","attribution":"\"Night Drive\" by La Machine is licensed under CC BY 4.0.","source":"jamendo","filetype":"mp3"},
            {"id":"a2","title":"Kick","creator":"Someone","duration":1200,"license":"cc0","license_version":"1.0","url":"https://example.org/a2.mp3","source":"freesound","filetype":"mp3"},
            {"id":"a3","title":"NC Track","creator":"Other","duration":180000,"license":"by-nc-nd","license_version":"3.0","url":"https://example.org/a3.mp3","source":"jamendo","filetype":"mp32"},
            {"id":"a4","title":"PD Track","creator":"Anon","duration":95000,"license":"pdm","license_version":"1.0","url":"https://example.org/a4.ogg","source":"wikimedia_audio","filetype":"ogg"}
          ]
        }"#;
        let (tracks, pages) = parse_openverse(ov).expect("parse openverse");
        assert_eq!(pages, 1);
        assert_eq!(tracks.len(), 4);
        assert_eq!(tracks[0].duration, 208.0, "Openverse duration is milliseconds");

        let by = filter_tracks(tracks.clone(), LicenseFilter::YoutubeSafe, 30.0);
        assert_eq!(by.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), vec!["Night Drive", "PD Track"]);
        let pd = filter_tracks(tracks.clone(), LicenseFilter::Cc0PublicDomain, 30.0);
        assert_eq!(pd.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), vec!["PD Track"]);
        let all = filter_tracks(tracks.clone(), LicenseFilter::AllCc, 30.0);
        assert_eq!(all.len(), 3, "short 1.2s clip must be filtered out");
        let all_short_ok = filter_tracks(tracks.clone(), LicenseFilter::AllCc, 0.0);
        assert_eq!(all_short_ok.len(), 4);

        // Internet Archive license URLs normalize to codes
        assert_eq!(normalize_license("https://creativecommons.org/licenses/by/4.0/"), "by");
        assert_eq!(normalize_license("http://creativecommons.org/publicdomain/zero/1.0/"), "cc0");
        assert_eq!(normalize_license("https://creativecommons.org/publicdomain/mark/1.0/"), "pdm");
        assert_eq!(normalize_license("https://creativecommons.org/licenses/by-nc-nd/3.0/"), "by-nc-nd");
        assert!(!license_youtube_safe("by-nc-nd"));
        assert!(license_youtube_safe("by"));

        assert_eq!(license_badge("by", "4.0"), "CC BY 4.0");
        assert_eq!(license_badge("cc0", "1.0"), "CC0 1.0");
        assert_eq!(license_badge("pdm", "1.0"), "Public Domain");
        assert!(license_needs_credit("by"));
        assert!(!license_needs_credit("cc0"));

        let credit = credit_line("Night Drive", "La Machine", "by", "4.0", "https://archive.org/details/x");
        assert!(credit.contains("\"Night Drive\" by La Machine"), "{credit}");
        assert!(credit.contains("CC BY 4.0"), "{credit}");
        assert!(credit.contains("https://creativecommons.org/licenses/by/4.0/"), "{credit}");
        assert!(credit.contains("https://archive.org/details/x"), "{credit}");

        assert_eq!(safe_filename("A/B: C?\"<>|*. "), "A_B_ C______");
        assert_eq!(safe_filename("   "), "track");
        assert_eq!(track_file_stem("Night Drive", "La Machine"), "La Machine - Night Drive");
        assert_eq!(track_file_stem("Fox72z - Hyper Synthwave", "Fox72z"), "Fox72z - Hyper Synthwave");
        assert_eq!(ext_from_url_or_type("https://prod.jamendo.com/?trackid=1&format=mp32", "mp32", None), "mp3");

        // Internet Archive parsing
        let search = r#"{"response":{"docs":[{"identifier":"night-drive","title":"Night Drive","creator":"LMDM","licenseurl":"https://creativecommons.org/licenses/by/4.0/"}]}}"#;
        let docs = parse_ia_search(search).unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].0, "night-drive");
        let meta = r#"{
          "metadata":{"title":"Night Drive","creator":"LMDM","licenseurl":"https://creativecommons.org/licenses/by/4.0/"},
          "files":[
            {"name":"01 - Chrome.mp3","format":"VBR MP3","length":"208.88","title":"Chrome","artist":"LMDM","source":"original"},
            {"name":"02 - Heart.flac","format":"Flac","length":"3:05","title":"Heart","source":"original"},
            {"name":"02 - Heart.mp3","format":"VBR MP3","length":"185.05","title":"Heart","source":"derivative"},
            {"name":"cover.jpg","format":"JPEG","source":"original"}
          ]
        }"#;
        let ia = parse_ia_metadata("night-drive", meta).unwrap();
        assert_eq!(ia.len(), 2, "derivative duplicate should be skipped");
        assert_eq!(ia[0].license, "by");
        assert_eq!(ia[0].license_version, "4.0");
        assert!((ia[0].duration - 208.88).abs() < 0.01);
        assert!((ia[1].duration - 185.0).abs() < 0.01, "mm:ss length");
        assert!(ia[0].audio_url.starts_with("https://archive.org/download/night-drive/01%20-%20Chrome.mp3"));
    }

    #[test]
    fn test_music_merge_dedupe_interleave() {
        use crate::music::*;
        let mk = |title: &str, artist: &str, src: &str, url: &str, dur: f64, lic: &str| OnlineTrack {
            id: url.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            duration: dur,
            license: lic.to_string(),
            license_version: "4.0".to_string(),
            source: src.to_string(),
            audio_url: url.to_string(),
            page_url: String::new(),
            attribution: String::new(),
            filetype: "mp3".to_string(),
            ..Default::default()
        };
        let ia = vec![
            mk("Iron Storm", "Band A", "Internet Archive", "ia1.mp3", 220.0, "by"),
            mk("Iron Storm", "Band A", "Internet Archive", "ia1.flac", 220.0, "by"), // same song, other format
            mk("Short Riff", "Band A", "Internet Archive", "ia2.mp3", 45.0, "by"),    // too short for 190s
            mk("DJ Mega Mix", "Band B", "Internet Archive", "ia3.mp3", 3600.0, "by"), // mix > 20 min
            mk("NC Song", "Band C", "Internet Archive", "ia4.mp3", 240.0, "by-nc"),
            mk("Free Doom", "Band D", "Internet Archive", "ia5.mp3", 200.0, "cc0"),
        ];
        let inc = vec![
            mk("Metalmania", "Kevin MacLeod", "Incompetech", "inc1.mp3", 230.0, "by"),
            mk("Public Jam", "Someone", "Incompetech", "inc2.mp3", 210.0, "cc0"),
        ];
        let merged = merge_and_rank(vec![ia.clone(), inc.clone()], LicenseFilter::YoutubeSafe, 190.0, 100);
        let titles: Vec<&str> = merged.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["Iron Storm", "Metalmania", "Public Jam", "Free Doom"], "{titles:?}");

        let pd_only = merge_and_rank(vec![ia.clone(), inc.clone()], LicenseFilter::Cc0PublicDomain, 190.0, 100);
        assert!(pd_only.iter().all(|t| matches!(t.license.as_str(), "cc0" | "pdm")));
        assert_eq!(pd_only.len(), 2);

        let all = merge_and_rank(vec![ia, inc], LicenseFilter::AllCc, 190.0, 100);
        assert!(all.iter().any(|t| t.license == "by-nc"));

        assert_eq!(LicenseFilter::ALL[0], LicenseFilter::YoutubeSafe);
        assert_eq!(LicenseFilter::YoutubeSafe.openverse_param(), "cc0,pdm,by");
    }

    #[test]
    fn test_incompetech_and_ccmixter_parsing() {
        use crate::music::*;
        let inc = r#"[
          {"title":"Metalmania","filename":"Metalmania.mp3","length":"00:03:50","genre":"19","feel":"Aggressive","description":"","collection":"26"},
          {"title":"Soft Piano","filename":"Soft Piano.mp3","length":"00:02:10","genre":"4","feel":"Calm","description":"","collection":"29"},
          {"title":"Burn The World Waltz","filename":"Burn The World Waltz .mp3","length":"00:03:20","genre":"19","feel":"Aggressive","description":"Nordic Metal talents","collection":null}
        ]"#;
        let t = parse_incompetech(inc, "metal").unwrap();
        let titles: Vec<&str> = t.iter().map(|x| x.title.as_str()).collect();
        assert_eq!(titles, vec!["Metalmania", "Burn The World Waltz"]);
        assert!((t[0].duration - 230.0).abs() < 0.01);
        assert_eq!(t[0].license, "by");
        assert!(t[1].audio_url.ends_with("Burn%20The%20World%20Waltz%20.mp3"), "{}", t[1].audio_url);

        let ccm = r#"[
          {"upload_name":"Finish Line","user_real_name":"CDK","license_url":"https://creativecommons.org/licenses/by/4.0/","file_page_url":"https://ccmixter.org/files/cdk/1","files":[{"download_url":"https://ccmixter.org/content/cdk/finish.mp3","file_format_info":{"ps":"2:55"}}]},
          {"upload_name":"NC Thing","user_name":"x","license_url":"http://creativecommons.org/licenses/by-nc/3.0/","files":[{"download_url":"https://ccmixter.org/content/x/nc.mp3","file_format_info":{"ps":"3:10"}}]}
        ]"#;
        let c = parse_ccmixter(ccm).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].license, "by");
        assert!((c[0].duration - 175.0).abs() < 0.01);
        assert_eq!(c[1].license, "by-nc");
    }

    #[test]
    fn test_music_library_scan_and_bpm_cache_roundtrip() {
        use crate::music::*;
        let dir = std::env::temp_dir().join(format!("clipfarm_unit_music_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Artist - Song.mp3"), vec![0u8; 2048]).unwrap();
        std::fs::write(dir.join("loop.wav"), vec![0u8; 1024]).unwrap();
        std::fs::write(dir.join("notes.txt"), b"ignore me").unwrap();
        let meta = TrackMeta {
            title: "Song".into(),
            artist: "Artist".into(),
            license: "by".into(),
            license_version: "4.0".into(),
            license_badge: "CC BY 4.0".into(),
            attribution: "credit".into(),
            ..TrackMeta::default()
        };
        std::fs::write(
            sidecar_path(&dir.join("Artist - Song.mp3")),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();

        let lib = scan_library(&dir);
        assert_eq!(lib.len(), 2, "only audio files are listed");
        let song = lib.iter().find(|t| t.file_name == "Artist - Song.mp3").unwrap();
        assert_eq!(song.meta.as_ref().map(|m| m.artist.as_str()), Some("Artist"));

        let mut cache = load_bpm_cache(&dir);
        assert!(cache.is_empty());
        cache_store(&mut cache, song, 124.5, vec![0.5, 1.0, 1.5], 200.0);
        save_bpm_cache(&dir, &cache).unwrap();
        let loaded = load_bpm_cache(&dir);
        let hit = cache_lookup(&loaded, song).expect("cache hit");
        assert_eq!(hit.bpm, 124.5);
        assert_eq!(hit.beats.len(), 3);

        // Import keeps names unique
        let src_dir = dir.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("loop.wav"), vec![1u8; 10]).unwrap();
        let imported = import_local_track(&src_dir.join("loop.wav"), &dir).unwrap();
        assert_eq!(imported.file_name().unwrap().to_str().unwrap(), "loop_1.wav");
        assert_eq!(scan_library(&dir).len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_real_ffmpeg_stitch_xfade_and_outro() {
        let Some(ff) = find_tool("ffmpeg") else {
            panic!("ffmpeg must be installed to run stitch test");
        };
        let Some(fp) = find_tool("ffprobe") else {
            panic!("ffprobe must be installed to run stitch test");
        };

        let tmp = std::env::temp_dir().join(format!("clipfarm_unit_stitch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let clip1 = tmp.join("clip1.mp4");
        let clip2 = tmp.join("clip2.mp4");
        let out_dir = tmp.join("_compiled");
        let arch_dir = tmp.join("_used");

        for (out_p, color, freq) in [(&clip1, "blue", 440), (&clip2, "red", 660)] {
            let status = cmd_no_window(&ff)
                .args([
                    "-hide_banner",
                    "-nostdin",
                    "-y",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("color=c={color}:s=640x360:r=30:d=3"),
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency={freq}:sample_rate=48000:duration=3"),
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                ])
                .arg(out_p)
                .status()
                .unwrap();
            assert!(status.success(), "Failed to generate synthetic clip");
        }

        let job = StitchJob {
            ffmpeg: ff,
            ffprobe: fp.clone(),
            segments: vec![
                ClipSegment {
                    path: clip1,
                    trim_start: 0.5,
                    trim_end: 2.5,
                },
                ClipSegment {
                    path: clip2,
                    trim_start: 0.5,
                    trim_end: 2.5,
                },
            ],
            clips_root: tmp.clone(),
            output_dir: out_dir,
            archive_dir: arch_dir,
            output_preset: OutputPreset::Original,
            crop_ultrawide_16_9: false,
            encoder: EncoderKind::Libx264,
            transition: TransitionPreset::FlashWhite,
            transition_dur: 0.4,
            render_companion_short: false,
            companion_short_max_secs: 120,
            companion_short_ai: None,
            outro_secs: 2,
            mute_game_audio: false,
            music_path: None,
            move_to_archive: false,
            output_label: "unit_stitch".to_string(),
            kill_montage: None,
            chapter_config: Default::default(),
            game_audio_volume: 1.0,
            music_volume: 0.35,
            audio_normalize_enabled: true,
            cancel: None,
        };

        let res = run_stitch(&job, |_pct, _msg| {}).expect("run_stitch failed");
        assert!(res.output_path.is_file());
        let info = probe_video(&fp, &res.output_path).expect("probe stitched output failed");
        // Expected duration: 2.0 + 2.0 - 0.4 (xfade) + 2.0 (outro) = 5.6s
        assert!(
            (info.duration - 5.6).abs() <= 0.6,
            "Expected ~5.6s stitched duration, got {:.2}s",
            info.duration
        );
        assert_eq!((info.width, info.height), (640, 360));
        assert!(info.has_audio);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod ai_tests {
    use crate::config::AppConfig;
    use crate::ollama::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn test_base64_encoder() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn test_contact_sheet_numbered_tiles_and_jpeg() {
        let colors: [[u8; 3]; 8] = [
            [200, 30, 30],
            [30, 200, 30],
            [30, 30, 200],
            [200, 200, 30],
            [200, 30, 200],
            [30, 200, 200],
            [120, 120, 120],
            [240, 140, 20],
        ];
        let frames: Vec<RgbaImage> = colors
            .iter()
            .map(|c| RgbaImage::from_pixel(688, 288, Rgba([c[0], c[1], c[2], 255])))
            .collect();
        let sheet = build_contact_sheet(&frames);
        // 8 tiles -> 4 columns x 2 rows of 384x216 with 6px gaps
        assert_eq!(sheet.dimensions(), (4 * 384 + 5 * 6, 2 * 216 + 3 * 6));
        let (tw, th, gap) = (384u32, 216u32, 6u32);
        for i in 0..8u32 {
            let (c, r) = (i % 4, i / 4);
            let x = gap + c * (tw + gap);
            let y = gap + r * (th + gap);
            assert_eq!(sheet.get_pixel(x + 8, y + 8).0[..3], [255, 113, 0], "tile {} badge border", i + 1);
            let mut white = 0;
            for yy in (y + 8)..(y + 8 + 47) {
                for xx in (x + 8)..(x + 8 + 40) {
                    if sheet.get_pixel(xx, yy).0[..3] == [255, 255, 255] {
                        white += 1;
                    }
                }
            }
            assert!(white > 20, "tile {} has no visible number ({white} white px)", i + 1);
            let body = sheet.get_pixel(x + tw - 20, y + th / 2).0;
            assert_eq!(body[..3], colors[i as usize], "tile {} body colour", i + 1);
        }
        let jpg = build_contact_sheet_jpeg(&frames).unwrap();
        assert!(jpg.starts_with(&[0xFF, 0xD8, 0xFF]), "not a JPEG");
        let decoded = image::load_from_memory(&jpg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), sheet.dimensions());

        // Fewer frames: 3 tiles -> 2 columns x 2 rows.
        let small = build_contact_sheet(&frames[..3]);
        assert_eq!(small.dimensions(), (2 * 384 + 3 * 6, 2 * 216 + 3 * 6));
    }

    #[test]
    fn test_ollama_pick_parser() {
        assert_eq!(
            parse_pick(r##"{"best": 3, "reason": "big explosion"}"##, 8).unwrap(),
            PickResult { best: 3, reason: "big explosion".into() }
        );
        let fenced = "BTjson\n{\"best\": 5, \"reason\": \"laser fire\"}\nBT".replace("BT", FENCE);
        assert_eq!(parse_pick(&fenced, 8).unwrap().best, 5);
        let prose = "Sure! Here is my answer:\nBT\n{\"best\": \"Frame 2\", \"reason\": \"close combat\"}\nBT\nHope that helps.".replace("BT", FENCE);
        let p = parse_pick(&prose, 8).unwrap();
        assert_eq!(p.best, 2);
        assert_eq!(p.reason, "close combat");
        assert_eq!(parse_pick("I think the best frame is 6 because it shows an explosion.", 8).unwrap().best, 6);
        assert_eq!(parse_pick("Frame #4", 8).unwrap().best, 4);
        assert_eq!(parse_pick(r##"{"best_frame": 7}"##, 8).unwrap().best, 7);
        assert!(parse_pick(r##"{"best": 12}"##, 8).is_err());
        assert!(parse_pick("no idea", 8).is_err());
    }

    #[test]
    fn test_ollama_suggestions_parser() {
        let clean = r##"{"thumb_lines": ["NO ESCAPE", "CLUTCH SQUAD", "HULL BREACH"], "title": "Squad Wipe FPS Highlights", "tags": ["squad wipe", "pvp", "clutch"]}"##;
        let s = parse_suggestions(clean).unwrap();
        assert_eq!(s.thumb_lines, vec!["NO ESCAPE", "CLUTCH SQUAD", "HULL BREACH"]);
        assert_eq!(s.title, "Squad Wipe FPS Highlights");
        assert_eq!(s.tags, "squad wipe, pvp, clutch");

        let fenced = "BTjson\n{\"thumbnail_text\": [\"TOTAL CHAOS\", \"NO MERCY\"], \"title\": \"Chaos\", \"tags\": \"a, b\"}\nBT".replace("BT", FENCE);
        let s = parse_suggestions(&fenced).unwrap();
        assert_eq!(s.thumb_lines, vec!["TOTAL CHAOS", "NO MERCY"]);
        assert_eq!(s.tags, "a, b");

        let messy = "Here are some ideas:\n1. NO ESCAPE\n2) HULL DOWN\n- ZERO MERCY\n4. EXTRA\nTitle: Big Space Battle\nTags: fps, space";
        let s = parse_suggestions(messy).unwrap();
        assert_eq!(s.thumb_lines, vec!["NO ESCAPE", "HULL DOWN", "ZERO MERCY", "EXTRA"]);
        assert_eq!(s.title, "Big Space Battle");
        assert_eq!(s.tags, "fps, space");

        let long = (0..200).map(|i| format!("tag{i}")).collect::<Vec<_>>().join(", ");
        let long_tags = format!(r##"{{"title": "T", "tags": "{long}"}}"##);
        let s = parse_suggestions(&long_tags).unwrap();
        assert!(s.tags.chars().count() <= 500);
        assert!(parse_suggestions("").is_err());
    }

    #[test]
    fn test_ollama_tags_and_model_resolution() {
        let tags = r##"{"models":[{"name":"qwen2.5vl:7b","model":"qwen2.5vl:7b"},{"name":"llama3.2:3b"}]}"##;
        let list = parse_tags(tags).unwrap();
        assert_eq!(list, vec!["llama3.2:3b", "qwen2.5vl:7b"]);
        assert_eq!(resolve_model("qwen2.5vl:7b", &list), "qwen2.5vl:7b");
        assert_eq!(resolve_model("qwen2.5vl", &list), "qwen2.5vl:7b");
        assert_eq!(resolve_model("missing:1b", &list), "qwen2.5vl:7b");
        assert_eq!(resolve_model("custom", &[]), "custom");
    }

    #[test]
    fn test_config_ai_backwards_compatible() {
        let old = r##"{"clips_dir": "C:/clips", "output_dir": "C:/clips/_compiled", "snap_to_beats": true}"##;
        let cfg: AppConfig = serde_json::from_str(old).unwrap();
        assert!(!cfg.ai_enabled);
        assert_eq!(cfg.ollama_url, DEFAULT_OLLAMA_URL);
        assert_eq!(cfg.ollama_model, DEFAULT_OLLAMA_MODEL);
        assert!(cfg.snap_to_beats);

        let new = r##"{"ai_enabled": true, "ollama_url": "http://127.0.0.1:11434", "ollama_model": "llava:7b"}"##;
        let cfg: AppConfig = serde_json::from_str(new).unwrap();
        assert!(cfg.ai_enabled);
        assert_eq!(cfg.ollama_url, "http://127.0.0.1:11434");
        assert_eq!(cfg.ollama_model, "llava:7b");

        let d = AppConfig::default();
        assert!(!d.ai_enabled);
        let round: AppConfig = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(round.ollama_model, DEFAULT_OLLAMA_MODEL);
    }

    #[test]
    fn test_spread_timestamps() {
        let t = spread_timestamps(100.0, 8);
        assert_eq!(t.len(), 8);
        assert!(t.windows(2).all(|w| w[0] < w[1]));
        assert!(t[0] > 0.0 && *t.last().unwrap() < 100.0);
    }

    const FENCE: &str = "```";

    #[test]
    fn test_ollama_request_is_token_capped_and_bounded() {
        let b = build_generate_body("qwen2.5vl:7b", "hi", vec![]);
        assert_eq!(b["options"]["num_predict"].as_u64(), Some(MAX_PREDICT_TOKENS as u64));
        assert!(MAX_PREDICT_TOKENS <= 512);
        assert_eq!(b["options"]["num_ctx"].as_u64(), Some(REQUEST_NUM_CTX as u64));
        assert_eq!(b["stream"].as_bool(), Some(true));
        assert!(AI_TIMEOUT_SECS <= 90);
    }


    fn flat(c: [u8; 3]) -> RgbaImage {
        RgbaImage::from_pixel(320, 180, Rgba([c[0], c[1], c[2], 255]))
    }

    /// Dark starfield-ish background with an optional bright orange "explosion" blob.
    fn scene(explosion: bool) -> RgbaImage {
        let mut img = RgbaImage::from_pixel(320, 180, Rgba([8, 8, 14, 255]));
        for y in 0..180u32 {
            for x in 0..320u32 {
                if (x * 7 + y * 13) % 97 == 0 {
                    img.put_pixel(x, y, Rgba([120, 120, 130, 255]));
                }
            }
        }
        if explosion {
            for y in 50..130u32 {
                for x in 110..210u32 {
                    let dx = x as f32 - 160.0;
                    let dy = y as f32 - 90.0;
                    let d = (dx * dx + dy * dy).sqrt();
                    if d < 38.0 {
                        let t = 1.0 - d / 38.0;
                        img.put_pixel(x, y, Rgba([255, (120.0 + 130.0 * t) as u8, (20.0 + 150.0 * t) as u8, 255]));
                    }
                }
            }
            for i in 0..60u32 {
                let x = 60 + i * 3;
                let y = 150 - (i % 7) * 3;
                if x < 320 && y < 180 {
                    img.put_pixel(x, y, Rgba([200, 210, 255, 255]));
                }
            }
        }
        img
    }

    #[test]
    fn test_action_score_prefers_explosions_over_empty_space() {
        let empty = action_score(&scene(false));
        let boom = action_score(&scene(true));
        let black = action_score(&flat([0, 0, 0]));
        let dark = action_score(&flat([12, 12, 16]));
        assert!(boom > empty * 1.8, "boom {boom} vs empty {empty}");
        assert!(empty > black, "empty {empty} vs black {black}");
        assert!(boom > dark * 3.0, "boom {boom} vs dark {dark}");
        assert!(action_score(&RgbaImage::new(0, 0)) == 0.0);
    }

    #[test]
    fn test_select_peaks_distinct_and_time_ordered() {
        let times: Vec<f64> = (0..20).map(|i| i as f64).collect();
        let mut scores = vec![0.1f32; 20];
        scores[5] = 0.9;
        scores[6] = 0.95;
        scores[7] = 0.92;
        scores[12] = 0.8;
        scores[18] = 0.7;
        let picks = select_peaks(&times, &scores, 3, 3.0);
        assert_eq!(picks.len(), 3);
        assert!(picks.windows(2).all(|w| times[w[0]] < times[w[1]]), "time ordered");
        assert!(picks.contains(&6), "keeps the strongest of the cluster");
        assert!(!picks.contains(&5) && !picks.contains(&7), "drops near-duplicates");
        assert!(picks.contains(&12) && picks.contains(&18));
        let picks = select_peaks(&times, &scores, 5, 6.0);
        assert_eq!(picks.len(), 5);
        assert_eq!(select_peaks(&[1.0, 2.0], &[0.5, 0.6], 8, 1.0).len(), 2);
    }

    #[test]
    fn test_candidate_count_bounds() {
        assert_eq!(candidate_count(5.0), 24);
        assert_eq!(candidate_count(60.0), 40);
        assert_eq!(candidate_count(3600.0), 96);
    }

    #[test]
    fn test_split_png_stream() {
        let enc = |img: RgbaImage| {
            let mut b = Vec::new();
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png)
                .unwrap();
            b
        };
        let a = enc(scene(true));
        let c = enc(scene(false));
        let mut joined = a.clone();
        joined.extend_from_slice(&c);
        joined.extend_from_slice(&a);
        let parts = split_png_stream(&joined);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], &a[..]);
        assert_eq!(parts[1], &c[..]);
        for p in parts {
            assert!(crate::thumbnail::decode_png_rgba(p).is_ok());
        }
        assert!(split_png_stream(b"garbage").is_empty());
    }

    #[test]
    fn test_refined_prompts_and_vibe_hint() {
        let p = prompt_suggest("Boss Fight Gone Wrong.mp4", "");
        assert!(p.contains("Boss Fight Gone Wrong"));
        assert!(p.contains("SPACE COMBAT"));
        assert!(p.contains("Do NOT"));
        assert!(p.contains("14 different"));
        assert!(p.contains("5 candidate thumbnail lines"));
        assert!(!p.contains("likely a specific game"), "no hardcoded game");
        assert!(!p.contains("channel/vibe as:"));
        let p2 = prompt_suggest("clip.mp4", "fast-paced FPS highlights, funny hype hooks");
        assert!(p2.contains("fast-paced FPS highlights, funny hype hooks"));
        let b = prompt_best_frame(8, "x.mp4", "racing sim");
        assert!(b.contains("racing sim") && b.contains("explosion"));
        let o = prompt_best_opener(3, &["a.mp4".into(), "b.mp4".into(), "c.mp4".into()], "funny");
        assert!(o.contains("first 3 seconds") && o.contains("funny") && o.contains("2: b.mp4"));

        let pick = build_generate_body_opts("m", "p", vec![], PICK_OPTS);
        assert_eq!(pick["options"]["temperature"].as_f64().map(|t| (t * 100.0).round()), Some(15.0));
        assert!(pick["options"].get("seed").is_none());
        let sug = build_generate_body_opts("m", "p", vec![], suggest_opts());
        assert_eq!(sug["options"]["temperature"].as_f64().map(|t| (t * 100.0).round()), Some(75.0));
        assert_eq!(sug["options"]["top_p"].as_f64().map(|t| (t * 100.0).round()), Some(90.0));
        assert!(sug["options"]["seed"].is_u64());
        assert_eq!(sug["options"]["num_predict"].as_u64(), Some(320));
    }

    #[test]
    fn test_clean_thumb_lines_and_tags() {
        let lines: Vec<String> = ["Space Combat", "gone in seconds", "Boss Fight Gone Wrong", "GAMEPLAY", "Wrong System!", "gone in seconds", "No Mercy"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let out = clean_thumb_lines(&lines, "Boss Fight Gone Wrong.mp4");
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], "NO MERCY");
        assert!(out.contains(&"GONE IN SECONDS".to_string()));
        assert!(!out.iter().any(|l| l.contains("BOSS FIGHT") || l == "SPACE COMBAT" || l == "GAMEPLAY"));
        let tags = clean_tags("Boss Fights, boss fights, #pvp, , clutching\nspace combat");
        assert_eq!(tags, "Boss Fights, pvp, clutching, space combat");
        let many: Vec<String> = (0..80).map(|i| format!("long tag number {i}")).collect();
        assert!(clean_tags(&many.join(", ")).chars().count() <= 500);
    }

    #[test]
    fn test_config_vibe_hint_default() {
        let cfg: AppConfig = serde_json::from_str(r##"{"ai_enabled": true}"##).unwrap();
        assert_eq!(cfg.ai_vibe_hint, "");
        let cfg: AppConfig = serde_json::from_str(r##"{"ai_vibe_hint": "phonk edits"}"##).unwrap();
        assert_eq!(cfg.ai_vibe_hint, "phonk edits");
    }

    #[test]
    fn test_parse_showinfo_times() {
        let log = "Input #0
[Parsed_showinfo_1 @ 0x1] n:   0 pts: 512 pts_time:0.0333333 duration: 256
[Parsed_showinfo_1 @ 0x1] n:   1 pts: 61952 pts_time:4.033333 duration: 256
other pts_time:99
";
        let t = parse_showinfo_times(log);
        assert_eq!(t.len(), 2);
        assert!((t[0] - 0.0333333).abs() < 1e-6 && (t[1] - 4.033333).abs() < 1e-6);
    }

    fn v(a: &[&str]) -> Vec<String> { a.iter().map(|s| s.to_string()).collect() }

    #[test]
    fn test_rank_thumb_lines_filters_and_prefers_hooks() {
        // Sample raw output from a local vision model on a boss fight clip
        let raw = v(&["BOSS FIGHT GOES WRONG", "AMBUSHED ON SYSTEM", "ALERT: SHIP SHUTTLE", "SYSTEM CRASH LOOMS", "OPPONENT'S TURN", "BAD DAY FOR YOU"]);
        let out = rank_thumb_lines(&raw, "Boss Fight Gone Wrong.mp4", "");
        assert_eq!(out.len(), 3);
        assert!(!out.iter().any(|l| l.contains("BOSS FIGHT")), "filename rewordings dropped: {out:?}");
        assert!(out.contains(&"BAD DAY FOR YOU".to_string()), "{out:?}");
        assert!(!out.contains(&"SYSTEM CRASH LOOMS".to_string()), "status report dropped: {out:?}");
        // Game name lines dropped
        let raw = v(&["STAR CITIZEN SCARE!", "YOU'RE DOOMED!", "TRAPPED!", "FIGHT OR FLIGHT?"]);
        let out = rank_thumb_lines(&raw, "clip.mp4", "Star Citizen PvP highlights");
        assert!(!out.iter().any(|l| l.contains("STAR CITIZEN")), "{out:?}");
        assert_eq!(out[0], "YOU'RE DOOMED!");
        // Repeated openings are spread out
        let raw = v(&["YOU'RE DOOMED!", "YOU'RE CAUGHT!", "YOU'RE IN TROUBLE!", "NO ESCAPE", "BIG MISTAKE"]);
        let out = rank_thumb_lines(&raw, "clip.mp4", "");
        assert_eq!(out.len(), 3);
        let you = out.iter().filter(|l| l.starts_with("YOU")).count();
        assert!(you <= 1 || out.len() < 3, "{out:?}");
    }

    #[test]
    fn test_parser_reads_candidates_pool() {
        let t = r##"{"candidates": ["A ONE", "B TWO"], "thumb_lines": ["C THREE"], "title": "T", "tags": "x"}"##;
        let s = parse_suggestions(t).unwrap();
        assert_eq!(s.thumb_lines, vec!["A ONE", "B TWO", "C THREE"]);
    }

    #[test]
    fn test_title_case_and_tag_franchise_filter() {
        assert_eq!(fix_title_case("BOSS FIGHT GONE WRONG: CRITICAL SYSTEM FAILURES"), "Boss Fight Gone Wrong: Critical System Failures");
        assert_eq!(fix_title_case("Boss Fight Gone Wrong"), "Boss Fight Gone Wrong");
        let tags = clean_tags_ctx("star citizen, space combat, boss fights, Star Wars, clutching", "boss_fight_clip.mp4", "FPS boss fights");
        assert_eq!(tags, "space combat, boss fights, clutching");
        let keep = clean_tags_ctx("star citizen, space combat", "star citizen haul.mp4", "");
        assert_eq!(keep, "star citizen, space combat");
    }

    #[test]
    fn test_parse_clip_order() {
        let r = parse_clip_order(r##"{"order": [3, 1, 5, 2, 4], "reason": "Hook first, big finale."}"##, 5).unwrap();
        assert_eq!(r.order, vec![2, 0, 4, 1, 3]);
        assert_eq!(r.reason, "Hook first, big finale.");
        assert!(!r.repaired);

        // duplicates + missing: 2 appears twice, 4 and 5 missing -> appended in original order
        let r = parse_clip_order(r##"{"order": [2, 2, 1, 3]}"##, 5).unwrap();
        assert_eq!(r.order, vec![1, 0, 2, 3, 4]);
        assert!(r.repaired);

        // out-of-range / zero dropped, strings accepted
        let r = parse_clip_order(r##"{"order": ["clip 3", 0, 9, 1]}"##, 3).unwrap();
        assert_eq!(r.order, vec![2, 0, 1]);
        assert!(r.repaired);

        // fenced + objects
        let fenced = "BT\n{\"order\": [{\"clip\": 2}, {\"clip\": 3}, {\"clip\": 1}]}\nBT".replace("BT", FENCE);
        let r = parse_clip_order(&fenced, 3).unwrap();
        assert_eq!(r.order, vec![1, 2, 0]);

        // plain text fallback
        let r = parse_clip_order("Order: 2, 1, 3", 3).unwrap();
        assert_eq!(r.order, vec![1, 0, 2]);

        assert!(parse_clip_order("no idea", 3).is_err());
        assert!(parse_clip_order(r##"{"order": [7, 8]}"##, 3).is_err());
    }

    #[test]
    fn test_apply_clip_order_keeps_excluded_in_place() {
        use std::path::PathBuf;
        let p = |s: &str| PathBuf::from(s);
        // a, X(excluded), b, c, Y(excluded), d
        let items: Vec<(PathBuf, bool)> = vec![
            (p("a"), true), (p("X"), false), (p("b"), true), (p("c"), true), (p("Y"), false), (p("d"), true),
        ];
        let candidates = vec![p("a"), p("b"), p("c"), p("d")];
        // new order: d, b, a, c
        let out = apply_clip_order(&items, |it| it.0.clone(), &candidates, &[3, 1, 0, 2]);
        let names: Vec<String> = out.iter().map(|it| it.0.to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["d", "X", "b", "a", "Y", "c"]);
    }

    #[test]
    fn test_wide_contact_sheet_12_tiles() {
        let frames: Vec<RgbaImage> = (0..12).map(|_| RgbaImage::from_pixel(320, 180, Rgba([40, 60, 80, 255]))).collect();
        let jpg = build_contact_sheet_wide_jpeg(&frames).unwrap();
        let img = image::load_from_memory(&jpg).unwrap();
        assert_eq!(img.width(), 4 * 384 + 5 * 6);
        assert_eq!(img.height(), 3 * 216 + 4 * 6);
        let b = build_generate_body_opts("m", "p", vec![], ORDER_OPTS);
        assert_eq!(b["options"]["temperature"].as_f64().map(|t| (t * 100.0).round()), Some(20.0));
    }

    #[test]
    fn test_music_parse_duration_input() {
        use crate::music::{parse_duration_input, DurationInput::*};
        assert_eq!(parse_duration_input("190"), Valid(190.0));
        assert_eq!(parse_duration_input("3:10"), Valid(190.0));
        assert_eq!(parse_duration_input("03:10"), Valid(190.0));
        assert_eq!(parse_duration_input("45"), Valid(45.0));
        assert_eq!(parse_duration_input(""), Empty);
        assert_eq!(parse_duration_input("   "), Empty);
        assert_eq!(parse_duration_input(" 3:10 "), Valid(190.0));
        assert_eq!(parse_duration_input("190s"), Valid(190.0));
        assert_eq!(parse_duration_input("1:02:03"), Valid(3723.0));
        assert_eq!(parse_duration_input("2.5"), Valid(2.5));
        for bad in ["abc", "3:", ":30", "3:75", "1:2:3:4", "-5", "3.1.0", "m:ss", "3:1a"] {
            assert_eq!(parse_duration_input(bad), Invalid, "{bad:?} should be invalid");
        }
        assert_eq!(crate::music::fmt_mss(190.0), "3:10");
        assert_eq!(crate::music::fmt_mss(45.0), "0:45");
    }

    #[test]
    fn test_music_live_filter_modes_and_license() {
        use crate::music::*;
        let mk = |title: &str, artist: &str, src: &str, dur: f64, lic: &str| OnlineTrack {
            id: title.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            duration: dur,
            license: lic.to_string(),
            license_version: "4.0".to_string(),
            source: src.to_string(),
            audio_url: format!("{title}.mp3"),
            page_url: String::new(),
            attribution: String::new(),
            filetype: "mp3".to_string(),
            ..Default::default()
        };
        // Pool order = relevance order.
        let pool = vec![
            mk("Long Epic", "A", "Internet Archive", 600.0, "by"),     // 0
            mk("Way Long", "B", "Internet Archive", 840.0, "cc0"),     // 1
            mk("Just Right", "C", "Incompetech", 192.0, "by"),         // 2
            mk("Bit Longer", "D", "Openverse", 205.0, "pdm"),          // 3
            mk("Too Short", "E", "ccMixter", 170.0, "by"),             // 4
            mk("Near Short", "F", "ccMixter", 165.0, "by"),            // 5
            mk("NC Song", "G", "Internet Archive", 195.0, "by-nc"),    // 6
            mk("Far Short", "H", "Internet Archive", 120.0, "by"),     // 7
            mk("Four Minutes", "Kevin", "Incompetech", 240.0, "by"),   // 8
        ];
        let titles = |idx: Vec<usize>| idx.iter().map(|&i| pool[i].title.as_str()).collect::<Vec<_>>();
        let target = match parse_duration_input("3:10") { DurationInput::Valid(v) => Some(v), _ => None };
        assert_eq!(target, Some(190.0));

        // At least (closest first): >= 190, closest to 190 first.
        let r = live_filter(&pool, LicenseFilter::YoutubeSafe, target, LengthMode::AtLeastClosest, "");
        assert_eq!(titles(r), vec!["Just Right", "Bit Longer", "Four Minutes", "Long Epic", "Way Long"]);

        // At least (relevance): >= 190 in pool order.
        let r = live_filter(&pool, LicenseFilter::YoutubeSafe, target, LengthMode::AtLeastRelevance, "");
        assert_eq!(titles(r), vec!["Long Epic", "Way Long", "Just Right", "Bit Longer", "Four Minutes"]);

        // Around ±30s: 160..220, closest first.
        let r = live_filter(&pool, LicenseFilter::YoutubeSafe, target, LengthMode::Around, "");
        assert_eq!(titles(r), vec!["Just Right", "Bit Longer", "Too Short", "Near Short"]);

        // License filters are client-side.
        let r = live_filter(&pool, LicenseFilter::AllCc, target, LengthMode::AtLeastClosest, "");
        assert_eq!(titles(r), vec!["Just Right", "NC Song", "Bit Longer", "Four Minutes", "Long Epic", "Way Long"]);
        let r = live_filter(&pool, LicenseFilter::Cc0PublicDomain, target, LengthMode::AtLeastClosest, "");
        assert_eq!(titles(r), vec!["Bit Longer", "Way Long"]);

        // No length: license + text only, pool order.
        let r = live_filter(&pool, LicenseFilter::YoutubeSafe, None, LengthMode::AtLeastClosest, "");
        assert_eq!(r, vec![0, 1, 2, 3, 4, 5, 7, 8]);
        let r = live_filter(&pool, LicenseFilter::AllCc, None, LengthMode::AtLeastClosest, "kevin");
        assert_eq!(titles(r), vec!["Four Minutes"]);
        let r = live_filter(&pool, LicenseFilter::AllCc, None, LengthMode::AtLeastClosest, "ccmixter");
        assert_eq!(titles(r), vec!["Too Short", "Near Short"]);

        // 4:00 target
        let r = live_filter(&pool, LicenseFilter::YoutubeSafe, Some(240.0), LengthMode::AtLeastClosest, "");
        assert_eq!(titles(r), vec!["Four Minutes", "Long Epic", "Way Long"]);
    }

    #[test]
    fn test_music_pool_safe_first_and_ia_batching() {
        use crate::music::*;
        let mk = |title: &str, url: &str, dur: f64, lic: &str| OnlineTrack {
            id: url.to_string(),
            title: title.to_string(),
            artist: "X".to_string(),
            duration: dur,
            license: lic.to_string(),
            license_version: String::new(),
            source: "Internet Archive".to_string(),
            audio_url: url.to_string(),
            page_url: String::new(),
            attribution: String::new(),
            filetype: "mp3".to_string(),
            ..Default::default()
        };
        let ia = vec![
            mk("NC One", "n1", 200.0, "by-nc"),
            mk("Safe One", "s1", 200.0, "by"),
            mk("Tiny SFX", "t1", 5.0, "by"),
            mk("Huge Mix", "m1", 3600.0, "cc0"),
            mk("Safe Two", "s2", 45.0, "cc0"),
            mk("ND One", "d1", 300.0, "by-nd"),
        ];
        let pool = build_pool(vec![ia.clone()], 500);
        let t: Vec<&str> = pool.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(t, vec!["Safe One", "Safe Two", "NC One", "ND One"], "{t:?}");

        // Cap keeps YouTube-safe tracks.
        let capped = build_pool(vec![ia.clone()], 2);
        assert!(capped.iter().all(|t| license_youtube_safe(&t.license)));

        let mut p = pool.clone();
        let added = append_to_pool(&mut p, vec![mk("Safe One", "s1", 200.0, "by"), mk("Safe Three", "s3", 100.0, "by")]);
        assert_eq!(added, 1);
        assert_eq!(p.len(), 5);

        let listing = IaListing {
            safe: (0..10).map(|i| format!("s{i}")).collect(),
            other: (0..10).map(|i| format!("o{i}")).collect(),
        };
        let mut done = std::collections::HashSet::new();
        let b1 = ia_take_batch(&listing, &done, 10);
        assert_eq!(b1.len(), 10);
        assert_eq!(b1.iter().filter(|i| i.starts_with('o')).count(), 2, "a few NC items per batch");
        done.extend(b1.iter().cloned());
        let cur = IaCursor { listing: listing.clone(), done: done.clone() };
        assert_eq!(cur.remaining(), 10);
        let b2 = ia_take_batch(&listing, &done, 10);
        assert_eq!(b2.len(), 10);
        assert!(b2.iter().all(|i| !done.contains(i)));
    }

    #[test]
    fn test_bundled_ffmpeg_lookup_prefers_exe_folder() {
        use crate::ffmpeg::bundled_tool_in;
        let root = std::env::temp_dir().join(format!("clipfarm_bundled_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ext = if cfg!(windows) { ".exe" } else { "" };

        // Nothing bundled yet
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(bundled_tool_in(&empty, "ffmpeg").is_none());

        // <exe_dir>/<tool> layout
        let side_dir = root.join("side");
        std::fs::create_dir_all(&side_dir).unwrap();
        let side = side_dir.join(format!("ffmpeg{ext}"));
        std::fs::write(&side, b"x").unwrap();
        assert_eq!(bundled_tool_in(&side_dir, "ffmpeg"), Some(side.clone()));
        assert!(bundled_tool_in(&side_dir, "ffprobe").is_none());

        // <exe_dir>/ffmpeg/bin/<tool> layout (installer + portable zip)
        let app = root.join("app");
        let bin = app.join("ffmpeg").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let bundled = bin.join(format!("ffmpeg{ext}"));
        std::fs::write(&bundled, b"x").unwrap();
        let probe = bin.join(format!("ffprobe{ext}"));
        std::fs::write(&probe, b"x").unwrap();
        assert_eq!(bundled_tool_in(&app, "ffmpeg"), Some(bundled.clone()));
        assert_eq!(bundled_tool_in(&app, "ffprobe"), Some(probe));
        assert!(bundled_tool_in(&app, "ffplay").is_none());

        // When both layouts exist, ffmpeg/bin wins (only possible where file names carry .exe)
        #[cfg(windows)]
        {
            let both_side = app.join(format!("ffmpeg{ext}"));
            std::fs::write(&both_side, b"x").unwrap();
            assert_eq!(bundled_tool_in(&app, "ffmpeg"), Some(bundled), "ffmpeg/bin wins over side-by-side");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod shorts_tests {
    use crate::config::TransitionPreset;
    use crate::ffmpeg::{cmd_no_window, find_tool, probe_video, EncoderKind, VideoInfo};
    use crate::shorts::*;

    /// Quiet baseline with loud bursts at the given seconds (0.5s bins).
    fn audio_with_bursts(dur: f64, bursts: &[f64]) -> Vec<f32> {
        let n = (dur / 0.5).ceil() as usize;
        let mut v: Vec<f32> = (0..n).map(|i| 0.05 + 0.005 * ((i % 3) as f32)).collect();
        for &b in bursts {
            let i = (b / 0.5) as usize;
            if i < n {
                v[i] = 0.9;
            }
            if i + 1 < n {
                v[i + 1] = 0.6;
            }
        }
        v
    }

    fn visual_with_peaks(dur: f64, peaks: &[f64]) -> Vec<(f64, f32)> {
        let mut out = Vec::new();
        let mut t = 0.5;
        while t < dur {
            let hot = peaks.iter().any(|&p| (p - t).abs() < 1.0);
            out.push((t, if hot { 1.6 } else { 0.3 }));
            t += 1.0;
        }
        out
    }

    #[test]
    fn test_shorts_combined_peaks_spacing_and_merge() {
        let dur = 180.0;
        let audio = audio_with_bursts(dur, &[20.0, 22.0, 60.0, 120.0]);
        let visual = visual_with_peaks(dur, &[20.0, 60.0, 150.0]);
        let hs = detect_highlights(&audio, &visual, dur);
        assert!(hs.len() >= 3, "expected several highlights, got {}", hs.len());
        // Time ordered and non-overlapping after merging.
        for w in hs.windows(2) {
            assert!(w[0].start <= w[1].start);
            assert!(w[0].end < w[1].start, "windows overlap: {:?} {:?}", w[0], w[1]);
        }
        for h in &hs {
            assert!(h.start >= 0.0 && h.end <= dur + 1e-6);
            assert!(h.len() >= 0.5);
        }
        let near = |t: f64| hs.iter().any(|h| h.start <= t && t <= h.end);
        assert!(near(20.0), "burst at 20s not covered");
        assert!(near(60.0), "burst at 60s not covered");
        assert!(near(120.0), "audio-only burst at 120s not covered");
        // Close bursts at 20s and 22s must end up in one merged window.
        let covering: Vec<_> = hs.iter().filter(|h| h.start <= 22.0 && 20.0 <= h.end).collect();
        assert_eq!(covering.len(), 1);
        let both = hs.iter().find(|h| h.start <= 20.0 && 20.0 <= h.end).unwrap();
        assert_eq!(both.kind, PeakKind::Explosion);

        // No audio at all still works from visual action.
        let hs2 = detect_highlights(&[], &visual, dur);
        assert!(hs2.iter().any(|h| h.start <= 150.0 && 150.0 <= h.end));
        assert!(hs2.iter().all(|h| h.kind == PeakKind::Action));
    }

    #[test]
    fn test_shorts_budget_and_hook_first_order() {
        let dur = 400.0;
        let bursts: Vec<f64> = (1..30).map(|i| i as f64 * 13.0).collect();
        let audio = audio_with_bursts(dur, &bursts);
        let visual = visual_with_peaks(dur, &bursts);
        let base = detect_highlights(&audio, &visual, dur);
        assert!(base.len() > 10);

        for max in [120.0, 60.0, 30.0] {
            let mut list = base.clone();
            fit_to_budget(&mut list, max, TransitionPreset::InstantCut);
            let total = included_total(&list, TransitionPreset::InstantCut);
            assert!(total <= max + 1e-6, "total {total} exceeds {max}");
            assert!(total > max * 0.5, "budget underused: {total} of {max}");
            assert!(list.iter().any(|h| h.included));
        }

        let mut list = base.clone();
        fit_to_budget(&mut list, 120.0, TransitionPreset::InstantCut);
        apply_order(&mut list, OrderMode::Chronological);
        for w in list.windows(2) {
            assert!(w[0].start <= w[1].start);
        }

        apply_order(&mut list, OrderMode::HookFirst);
        let inc: Vec<&Highlight> = list.iter().filter(|h| h.included).collect();
        assert!(inc.len() >= 3);
        let best = inc.iter().map(|h| h.score).fold(0.0f32, f32::max);
        assert!((list[0].score - best).abs() < 1e-6, "hook should be the strongest moment");
        assert!(list[0].included);
        let last = list.last().unwrap();
        assert!(last.included, "finale should be included");
        let second = inc.iter().map(|h| h.score).filter(|s| *s < best - 1e-9).fold(0.0f32, f32::max);
        assert!(last.score >= second - 1e-6 || (last.score - best).abs() < 1e-6);
        let middle: Vec<f64> = list[1..list.len() - 1].iter().map(|h| h.start).collect();
        for w in middle.windows(2) {
            assert!(w[0] <= w[1], "middle should stay chronological");
        }
        assert_eq!(list.len(), base.len(), "ordering must not lose highlights");
    }

    #[test]
    fn test_shorts_crop_math_and_filtergraphs() {
        // 1920x1080 -> 608x1080 crop (even), pan moves it across.
        let (x0, y0, w0, h0) = crop_rect_9_16(1920, 1080, -1.0);
        let (xc, yc, wc, hc) = crop_rect_9_16(1920, 1080, 0.0);
        let (x1, y1, w1, h1) = crop_rect_9_16(1920, 1080, 1.0);
        for v in [w0, h0, wc, hc, w1, h1, x0, xc, x1] {
            assert_eq!(v % 2, 0);
        }
        assert_eq!((y0, yc, y1), (0, 0, 0));
        assert_eq!((w0, wc, w1), (608, 608, 608));
        assert_eq!((h0, hc, h1), (1080, 1080, 1080));
        assert_eq!(x0, 0);
        assert_eq!(xc, 656);
        assert_eq!(x1, 1312);
        assert_eq!(x1 + w1, 1920);
        let ratio = wc as f64 / hc as f64;
        assert!((ratio - 9.0 / 16.0).abs() < 0.01);

        let info = VideoInfo { duration: 60.0, width: 1920, height: 1080, fps: 60.0, has_audio: true };
        let mk = |framing: FramingMode, pan: f32| ShortJob {
            ffmpeg: "ffmpeg".into(),
            source: "in.mp4".into(),
            info: info.clone(),
            segments: vec![
                ShortSegment { start: 1.0, end: 8.0 },
                ShortSegment { start: 20.0, end: 27.0 },
                ShortSegment { start: 40.0, end: 47.5 },
            ],
            output_dir: "out".into(),
            framing,
            pan,
            transition: TransitionPreset::QuickFade,
            keep_game_audio: true,
            game_audio_volume: 1.0,
            music_path: None,
            music_volume: 0.35,
            audio_normalize_enabled: true,
            encoder: EncoderKind::Libx264,
        };
        let (fc, v, a, total) = build_short_filter(&mk(FramingMode::CenterCrop, 0.0));
        assert!(fc.contains("crop=608:1080:656:0"));
        assert!(fc.contains("scale=1080:1920"));
        assert!(fc.contains("xfade=transition=fade"));
        assert!(!fc.contains("filter_complex_script"));
        assert_eq!(v, "[vout]");
        assert!(a.is_some());
        assert!((total - (7.0 + 7.0 + 7.5 - 0.6)).abs() < 0.01, "total {total}");

        let (fc_l, _, _, _) = build_short_filter(&mk(FramingMode::CenterCrop, -1.0));
        assert!(fc_l.contains("crop=608:1080:0:0"));
        let (fc_r, _, _, _) = build_short_filter(&mk(FramingMode::CenterCrop, 1.0));
        assert!(fc_r.contains("crop=608:1080:1312:0"));

        let (fc_b, _, _, _) = build_short_filter(&mk(FramingMode::BlurredBackground, 0.0));
        assert!(fc_b.contains("gblur"));
        assert!(fc_b.contains("overlay=(W-w)/2:(H-h)/2"));
        assert!(fc_b.contains("scale=1080:1920"));
        assert!(!fc_b.contains("crop=608"));
        assert!(!fc_b.contains("filter_complex_script"));

        let img = image::RgbaImage::from_pixel(640, 360, image::Rgba([200, 80, 20, 255]));
        for (m, p) in [(FramingMode::CenterCrop, -1.0), (FramingMode::CenterCrop, 1.0), (FramingMode::BlurredBackground, 0.0)] {
            let prev = render_preview(&img, m, p);
            assert_eq!((prev.width(), prev.height()), (270, 480));
        }
    }

    #[test]
    fn test_shorts_ai_pick_parser() {
        let (p, r, s) = parse_shorts_picks(
            "{\"picks\":[{\"n\":3,\"reason\":\"big blast\"},{\"n\":1,\"reason\":\"hook\"},{\"n\":3}],\"summary\":\"Punchy.\"}",
            4,
        )
        .unwrap();
        assert_eq!(p, vec![2, 0]);
        assert_eq!(r[0], "big blast");
        assert_eq!(s, "Punchy.");
        let (p2, _, _) = parse_shorts_picks("{\"picks\":[2, 4, 9]}", 4).unwrap();
        assert_eq!(p2, vec![1, 3]);
        assert!(parse_shorts_picks("nope", 4).is_err());
    }

    #[test]
    fn test_real_ffmpeg_shorts_export_vertical() {
        let Some(ff) = find_tool("ffmpeg") else { panic!("ffmpeg required") };
        let Some(fp) = find_tool("ffprobe") else { panic!("ffprobe required") };
        let tmp = std::env::temp_dir().join(format!("clipfarm_unit_shorts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let src = tmp.join("gameplay_sample.mp4");
        // 40s 1280x720 test video with periodic bright flashes and audio beeps.
        let st = cmd_no_window(&ff)
            .args([
                "-hide_banner", "-nostdin", "-y", "-v", "error",
                "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=40",
                "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000:duration=40",
                "-vf", "eq=brightness='if(lt(mod(t,10),0.6),0.5,0)':eval=frame",
                "-g", "30",
                "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
                "-c:a", "aac", "-shortest",
            ])
            .arg(&src)
            .status()
            .unwrap();
        assert!(st.success(), "failed to synthesize test video");

        let scan = scan_video(&ff, &fp, &src, None).expect("scan failed");
        assert!(!scan.highlights.is_empty(), "scan found no highlights");
        let mut list = scan.highlights.clone();
        fit_to_budget(&mut list, 20.0, TransitionPreset::InstantCut);
        let segments: Vec<ShortSegment> = list
            .iter()
            .filter(|h| h.included)
            .map(|h| ShortSegment { start: h.start, end: h.end })
            .collect();
        assert!(!segments.is_empty());
        assert!(included_total(&list, TransitionPreset::InstantCut) <= 20.0 + 1e-6);
        let info = probe_video(&fp, &src).unwrap();

        for (mode, transition) in [
            (FramingMode::CenterCrop, TransitionPreset::InstantCut),
            (FramingMode::BlurredBackground, TransitionPreset::FlashWhite),
        ] {
            let job = ShortJob {
                ffmpeg: ff.clone(),
                source: src.clone(),
                info: info.clone(),
                segments: segments.clone(),
                output_dir: tmp.join("out"),
                framing: mode,
                pan: 0.5,
                transition,
                keep_game_audio: true,
                game_audio_volume: 1.0,
                music_path: None,
                music_volume: 0.35,
                audio_normalize_enabled: true,
                encoder: EncoderKind::Libx264,
            };
            let ctl = JobControl::new();
            let out = export_short(&job, &ctl, |_, _| {}).expect("export failed");
            let name = out.file_name().unwrap().to_string_lossy().to_string();
            assert!(name.starts_with("gameplay_sample_short_"), "unexpected name {name}");
            let o = probe_video(&fp, &out).expect("probe output");
            assert_eq!((o.width, o.height), (1080, 1920), "{:?} output size", mode);
            assert!(o.has_audio);
            let expect: f64 = segments.iter().map(|s| s.end - s.start).sum::<f64>()
                - transition_overlap(transition, segments.len());
            assert!((o.duration - expect).abs() < 1.0, "duration {:.2} vs expected {:.2}", o.duration, expect);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod shorts_audio_export_tests {
    use crate::config::TransitionPreset;
    use crate::ffmpeg::{cmd_no_window, find_tool, probe_video, EncoderKind};
    use crate::shorts::*;

    #[test]
    fn test_real_ffmpeg_shorts_music_without_game_audio_crossfade() {
        let Some(ff) = find_tool("ffmpeg") else { panic!("ffmpeg required") };
        let Some(fp) = find_tool("ffprobe") else { panic!("ffprobe required") };
        let tmp = std::env::temp_dir().join(format!("clipfarm_unit_shorts_music_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let src = tmp.join("gameplay_sample.mp4");
        let music = tmp.join("music_sample.mp3");
        let st = cmd_no_window(&ff)
            .args(["-hide_banner", "-nostdin", "-y", "-v", "error",
                "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=60",
                "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000:duration=60",
                "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
            .arg(&src).status().unwrap();
        assert!(st.success());
        let st = cmd_no_window(&ff)
            .args(["-hide_banner", "-nostdin", "-y", "-v", "error",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100:duration=5"])
            .arg(&music).status().unwrap();
        assert!(st.success());
        let info = probe_video(&fp, &src).unwrap();
        let segments: Vec<ShortSegment> = (0..9)
            .map(|k| ShortSegment { start: k as f64 * 6.0, end: k as f64 * 6.0 + 4.0 })
            .collect();
        for transition in [TransitionPreset::QuickFade, TransitionPreset::FlashWhite, TransitionPreset::InstantCut] {
            for (keep, mus) in [(false, true), (false, false), (true, true)] {
                let job = ShortJob {
                    ffmpeg: ff.clone(),
                    source: src.clone(),
                    info: info.clone(),
                    segments: segments.clone(),
                    output_dir: tmp.join("out"),
                    framing: FramingMode::CenterCrop,
                    pan: 0.0,
                    transition,
                    keep_game_audio: keep,
                    game_audio_volume: 1.0,
                    music_path: if mus { Some(music.clone()) } else { None },
                    music_volume: 0.35,
                    audio_normalize_enabled: true,
                    encoder: EncoderKind::Libx264,
                };
                let out = export_short(&job, &JobControl::new(), |_, _| {})
                    .unwrap_or_else(|e| panic!("export failed keep={keep} music={mus} {transition:?}: {e}"));
                let o = probe_video(&fp, &out).unwrap();
                assert_eq!((o.width, o.height), (1080, 1920));
                assert!(o.has_audio, "keep={keep} music={mus} {transition:?}: missing audio");
                let _ = std::fs::remove_file(&out);
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod mega_cook_tests {
    use crate::config::{default_music_volume, AppConfig};
    use crate::music::{
        build_music_preview_args, is_slop_track, live_filter_curated, source_tier_label,
        track_quality_score, LengthMode, LicenseFilter, OnlineTrack,
    };
    use crate::preview_player::{
        build_audio_preview_args, build_video_preview_args, build_video_vf, preview_dimensions,
        PreviewFraming,
    };
    use std::path::Path;

    fn mk_track(title: &str, artist: &str, source: &str, license: &str, duration: f64) -> OnlineTrack {
        OnlineTrack {
            id: format!("{source}:{title}"),
            title: title.to_string(),
            artist: artist.to_string(),
            duration,
            license: license.to_string(),
            license_version: "4.0".to_string(),
            source: source.to_string(),
            audio_url: format!("https://example.com/{}.mp3", title.replace(' ', "_")),
            page_url: "https://example.com/track".to_string(),
            attribution: String::new(),
            filetype: "mp3".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn test_music_slop_filter_and_quality_ranking() {
        let studio = mk_track("Neon Horizon", "Kevin MacLeod", "Incompetech", "by", 185.0);
        let curated = mk_track("Cyber Drift", "Synth Artist", "ccMixter", "by", 160.0);
        let archive_good = mk_track("Starlight Run", "Netlabel Band", "Internet Archive", "cc0", 210.0);
        let podcast = mk_track("Episode 01 - Tech Podcast Interview", "Host", "Internet Archive", "by", 1800.0);
        let sfx = mk_track("Laser Sound Effect SFX", "Foley Pack", "Openverse", "cc0", 25.0);
        let too_short = mk_track("Tiny Jingle", "Artist", "Openverse", "cc0", 8.0);
        let junk = mk_track("0001", "", "Internet Archive", "cc0", 120.0);

        assert!(!is_slop_track(&studio));
        assert!(!is_slop_track(&curated));
        assert!(!is_slop_track(&archive_good));
        assert!(is_slop_track(&podcast));
        assert!(is_slop_track(&sfx));
        assert!(is_slop_track(&too_short));
        assert!(is_slop_track(&junk));

        assert_eq!(source_tier_label(&studio.source), "Studio");
        assert_eq!(source_tier_label(&curated.source), "Curated");
        assert_eq!(source_tier_label(&archive_good.source), "Archive");

        // Studio track ranks above curated & archive, and slop gets negative score
        assert!(track_quality_score(&studio) > track_quality_score(&curated));
        assert!(track_quality_score(&curated) > track_quality_score(&archive_good) - 10);
        assert!(track_quality_score(&podcast) < 0);

        let pool = vec![podcast, archive_good, sfx, curated, studio, too_short, junk];
        let filtered = live_filter_curated(
            &pool,
            LicenseFilter::YoutubeSafe,
            None,
            LengthMode::AtLeastRelevance,
            "",
            true,
        );
        // Only the 3 real music tracks survive when curated_only = true, with Studio ranked #1
        assert_eq!(filtered.len(), 3);
        assert_eq!(pool[filtered[0]].source, "Incompetech");

        // With curated_only = false, slop tracks with valid duration are not filtered out
        let unfiltered = live_filter_curated(
            &pool,
            LicenseFilter::YoutubeSafe,
            None,
            LengthMode::AtLeastRelevance,
            "",
            false,
        );
        assert!(unfiltered.len() > filtered.len());
    }

    #[test]
    fn test_volume_config_defaults_and_ffplay_args() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.music_preview_volume, 45);
        assert_eq!(default_music_volume(), 45);
        assert!(!cfg.music_preview_muted);
        assert!(cfg.music_curated_only);

        // Old config JSON missing the new fields deserializes cleanly with safe defaults
        let old_json = r#"{"outro_secs": 8}"#;
        let parsed: AppConfig = serde_json::from_str(old_json).expect("deserialize old config");
        assert_eq!(parsed.music_preview_volume, 45);
        assert!(!parsed.music_preview_muted);
        assert!(parsed.music_curated_only);

        // Volume & seek offset args for ffplay
        let args0 = build_music_preview_args("https://example.com/a.mp3", 45, 0.0);
        assert!(args0.windows(2).any(|w| w == ["-volume", "45"]));
        assert!(!args0.iter().any(|a| a == "-ss"));

        let args_seek = build_music_preview_args("https://example.com/a.mp3", 120, 14.5);
        assert!(args_seek.windows(2).any(|w| w == ["-volume", "100"]));
        assert!(args_seek.windows(2).any(|w| w == ["-ss", "14.50"]));
    }

    #[test]
    fn test_preview_player_dimensions_and_commands() {
        // Landscape 4K scales cleanly to 640x360 even dimensions
        let (w, h) = preview_dimensions(3840, 2160, PreviewFraming::Original);
        assert_eq!((w, h), (640, 360));
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);

        // Ultrawide 3440x1440 fits within 640x360 with even height
        let (uw, uh) = preview_dimensions(3440, 1440, PreviewFraming::Original);
        assert!(uw <= 640 && uh <= 360);
        assert_eq!(uw % 2, 0);
        assert_eq!(uh % 2, 0);

        // Shorts framing is always 360x640
        assert_eq!(
            preview_dimensions(1920, 1080, PreviewFraming::ShortsCenterCrop { pan: 0.0 }),
            (360, 640)
        );
        assert_eq!(
            preview_dimensions(1920, 1080, PreviewFraming::ShortsBlurredBg),
            (360, 640)
        );

        // Center crop pan left/center/right math
        let vf_left = build_video_vf(1920, 1080, 360, 640, PreviewFraming::ShortsCenterCrop { pan: -1.0 });
        let vf_mid = build_video_vf(1920, 1080, 360, 640, PreviewFraming::ShortsCenterCrop { pan: 0.0 });
        let vf_right = build_video_vf(1920, 1080, 360, 640, PreviewFraming::ShortsCenterCrop { pan: 1.0 });
        assert!(vf_left.starts_with("crop=608:1080:0:0,scale=360:640"));
        assert!(vf_mid.starts_with("crop=608:1080:656:0,scale=360:640"));
        assert!(vf_right.starts_with("crop=608:1080:1312:0,scale=360:640"));

        let vf_blur = build_video_vf(1920, 1080, 360, 640, PreviewFraming::ShortsBlurredBg);
        assert!(vf_blur.contains("boxblur=16:2") && vf_blur.contains("overlay="));

        let still_args = build_video_preview_args(
            Path::new("clip.mp4"),
            12.34,
            640,
            360,
            18,
            PreviewFraming::Original,
            1920,
            1080,
            true,
        );
        assert!(still_args.windows(2).any(|w| w == ["-frames:v", "1"]));
        assert!(still_args.windows(2).any(|w| w == ["-ss", "12.340"]));

        let stream_args = build_video_preview_args(
            Path::new("clip.mp4"),
            5.0,
            360,
            640,
            18,
            PreviewFraming::ShortsCenterCrop { pan: 0.0 },
            1920,
            1080,
            false,
        );
        assert!(stream_args.windows(2).any(|w| w == ["-r", "18"]));
        assert!(stream_args.windows(2).any(|w| w == ["-pix_fmt", "rgb24"]));

        let audio_args = build_audio_preview_args(Path::new("clip.mp4"), 5.5, 45);
        assert!(audio_args.windows(2).any(|w| w == ["-volume", "45"]));
        assert!(audio_args.windows(2).any(|w| w == ["-ss", "5.500"]));
    }

    #[test]
    fn test_youtube_metadata_tags_clamping_and_shorts() {
        use crate::youtube::{
            build_video_metadata_json, format_clipboard_bundle, parse_and_clamp_tags,
            youtube_tags_char_count, UploadMetadata, YOUTUBE_TAGS_MAX_CHARS,
        };

        let (tags, count) = parse_and_clamp_tags("  #Gaming, PvP, gaming , Space Combat ; montage ", true);
        assert_eq!(tags, vec!["Gaming", "PvP", "Space Combat", "montage", "Shorts"]);
        assert_eq!(count, youtube_tags_char_count(&tags));
        assert!(count <= YOUTUBE_TAGS_MAX_CHARS);

        let many_tags = (0..60)
            .map(|i| format!("space combat clip highlight {i:02}"))
            .collect::<Vec<_>>()
            .join(", ");
        let (clamped, clamped_len) = parse_and_clamp_tags(&many_tags, true);
        assert!(!clamped.is_empty());
        assert!(clamped_len <= YOUTUBE_TAGS_MAX_CHARS);
        assert_eq!(youtube_tags_char_count(&clamped), clamped_len);

        let meta = UploadMetadata {
            title: "Insane Combat Montage".to_string(),
            description: "Best kills from tonight.".to_string(),
            tags_csv: "gaming, pvp, highlights".to_string(),
            category_id: "20".to_string(),
            privacy_status: "unlisted".to_string(),
            is_short: true,
            music_credit: "Music: Synth Drive by Artist (CC BY 4.0)".to_string(),
            publish_at: None,
        };
        let j = build_video_metadata_json(&meta);
        assert_eq!(j["snippet"]["title"], "Insane Combat Montage");
        assert_eq!(j["snippet"]["categoryId"], "20");
        assert_eq!(j["status"]["privacyStatus"], "unlisted");
        assert_eq!(j["status"]["selfDeclaredMadeForKids"], false);
        let desc = j["snippet"]["description"].as_str().unwrap();
        assert!(desc.contains("Music: Synth Drive by Artist"));
        assert!(desc.contains("#Shorts"));
        let arr = j["snippet"]["tags"].as_array().unwrap();
        assert!(arr.iter().any(|v| v == "Shorts"));

        let bad = UploadMetadata {
            title: "".to_string(),
            category_id: "not-a-number".to_string(),
            privacy_status: "bogus".to_string(),
            ..Default::default()
        };
        let j_bad = build_video_metadata_json(&bad);
        assert_eq!(j_bad["snippet"]["title"], "Untitled Video");
        assert_eq!(j_bad["snippet"]["categoryId"], "20");
        assert_eq!(j_bad["status"]["privacyStatus"], "private");

        let bundle = format_clipboard_bundle(&meta);
        assert!(bundle.contains("TITLE:\nInsane Combat Montage"));
        assert!(bundle.contains("Music: Synth Drive by Artist"));
        assert!(bundle.contains("#Shorts"));
        assert!(bundle.contains("TAGS:\ngaming, pvp, highlights, Shorts"));
    }

    #[test]
    fn test_youtube_oauth_callback_parsing() {
        use crate::youtube::parse_oauth_callback_request;

        let ok_req = "GET /callback?state=abc123def&code=4%2F0AfJohX_test%2Bcode&scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fyoutube.upload HTTP/1.1\r\nHost: 127.0.0.1:54321\r\n\r\n";
        let cb = parse_oauth_callback_request(ok_req);
        assert_eq!(cb.state.as_deref(), Some("abc123def"));
        assert_eq!(cb.code.as_deref(), Some("4/0AfJohX_test+code"));
        assert_eq!(cb.error, None);

        let err_req = "GET /callback?error=access_denied&error_description=User+cancelled+login&state=xyz HTTP/1.1\r\n\r\n";
        let cb_err = parse_oauth_callback_request(err_req);
        assert_eq!(cb_err.code, None);
        assert_eq!(cb_err.state.as_deref(), Some("xyz"));
        assert_eq!(cb_err.error.as_deref(), Some("access_denied"));
        assert_eq!(cb_err.error_description.as_deref(), Some("User cancelled login"));
    }

    #[test]
    fn test_youtube_content_range_formatting() {
        use crate::youtube::format_content_range;

        assert_eq!(format_content_range(0, 8_388_607, 20_000_000), "bytes 0-8388607/20000000");
        assert_eq!(format_content_range(8_388_608, 16_777_215, 20_000_000), "bytes 8388608-16777215/20000000");
        assert_eq!(format_content_range(16_777_216, 19_999_999, 20_000_000), "bytes 16777216-19999999/20000000");
    }

    #[test]
    fn test_app_config_youtube_serde_roundtrip() {
        use crate::config::AppConfig;

        let minimal: AppConfig = serde_json::from_str("{}").expect("deserialize empty config");
        assert!(minimal.youtube_client_id.is_empty());
        assert!(minimal.youtube_client_secret.is_empty());
        assert!(minimal.youtube_refresh_token.is_empty());
        assert!(minimal.youtube_channel_name.is_empty());
        assert_eq!(minimal.youtube_default_category, "20");
        assert_eq!(minimal.youtube_default_privacy, "private");

        let mut cfg = AppConfig::default();
        cfg.youtube_client_id = "test-client-id.apps.googleusercontent.com".to_string();
        cfg.youtube_client_secret = "test-secret".to_string();
        cfg.youtube_refresh_token = "test-refresh".to_string();
        cfg.youtube_channel_name = "Test Channel".to_string();
        cfg.youtube_default_category = "24".to_string();
        cfg.youtube_default_privacy = "unlisted".to_string();

        let json = serde_json::to_string(&cfg).expect("serialize");
        let back: AppConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.youtube_client_id, "test-client-id.apps.googleusercontent.com");
        assert_eq!(back.youtube_client_secret, "test-secret");
        assert_eq!(back.youtube_refresh_token, "test-refresh");
        assert_eq!(back.youtube_channel_name, "Test Channel");
        assert_eq!(back.youtube_default_category, "24");
        assert_eq!(back.youtube_default_privacy, "unlisted");
    }

    #[test]
    fn test_ai_text_drops_cjk_and_non_ascii() {
        use crate::ollama::{clean_tags, clean_thumb_lines, fix_title_case, prompt_suggest};

        let tags = clean_tags("space combat, ambush, 太空战斗, 伏击, dogfight, ★★, ok");
        assert!(tags.contains("space combat"), "{tags}");
        assert!(tags.contains("ambush"), "{tags}");
        assert!(tags.contains("dogfight"), "{tags}");
        assert!(!tags.contains('太') && !tags.contains('空'), "{tags}");
        assert!(tags.chars().all(|c| c.is_ascii()), "{tags}");
        assert!(!tags.split(',').any(|t| t.trim() == "ok" && false));
        // "ok" has 2 ascii alnum chars, so it survives.
        assert!(tags.split(',').any(|t| t.trim() == "ok"), "{tags}");

        let smart = clean_tags("pilot’s revenge, dash—cut");
        assert!(smart.chars().all(|c| c.is_ascii()), "{smart}");
        assert!(smart.contains("pilot's revenge"), "{smart}");

        let lines = clean_thumb_lines(
            &[
                "THEY REGRET IT".to_string(),
                "完蛋了啊".to_string(),
                "CAUGHT SLIPPING".to_string(),
            ],
            "clip.mp4",
        );
        assert!(lines.iter().all(|l| l.chars().all(|c| c.is_ascii())), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains('完')), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("REGRET") || l.contains("CAUGHT")), "{lines:?}");

        assert_eq!(fix_title_case("太空战斗 Highlights"), "");
        assert_eq!(fix_title_case("Boss Fight Gone Wrong"), "Boss Fight Gone Wrong");

        let prompt = prompt_suggest("clip.mp4", "");
        assert!(prompt.contains("English only"));
        assert!(prompt.contains("plain ASCII"));
    }

    #[test]
    fn test_thumbnail_aspect_modes() {
        use crate::thumbnail::{render_thumbnail, ThumbAspect, ThumbParams, SHORT_H, SHORT_W, OUT_H, OUT_W};
        use image::{Rgba, RgbaImage};

        let mut src = RgbaImage::new(1080, 1920);
        for (x, y, p) in src.enumerate_pixels_mut() {
            *p = Rgba([((x * 255) / 1080) as u8, ((y * 255) / 1920) as u8, 90, 255]);
        }
        let mut params = ThumbParams {
            top_text: "SHORT THUMBNAIL TEXT THAT IS LONG".to_string(),
            bottom_text: "VERTICAL".to_string(),
            ..ThumbParams::default()
        };
        params.aspect = ThumbAspect::Shorts9x16;
        let portrait = render_thumbnail(&src, &params);
        assert_eq!(portrait.dimensions(), (SHORT_W, SHORT_H));
        assert_eq!(ThumbAspect::for_source(1080, 1920), ThumbAspect::Shorts9x16);

        params.aspect = ThumbAspect::Landscape16x9;
        let landscape = render_thumbnail(&src, &params);
        assert_eq!(landscape.dimensions(), (OUT_W, OUT_H));
        assert_eq!(ThumbAspect::for_source(1920, 1080), ThumbAspect::Landscape16x9);
    }
    #[test]
    fn test_youtube_ui_headless_clicks_do_not_panic() {
        use crate::youtube_ui::YouTubeUi;
        use eframe::egui::{self, Event, PointerButton, Pos2};

        let ctx = egui::Context::default();
        crate::theme::apply_theme(&ctx);
        let mut yt = YouTubeUi::new();
        let mut cfg = AppConfig::default();
        let videos = Vec::new();
        let thumbs = Vec::new();

        let mut run = |yt: &mut YouTubeUi, cfg: &mut AppConfig, events: Vec<Event>, size: egui::Vec2| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = yt.ui(ui, ctx, cfg, &videos, &thumbs);
                });
            });
        };

        let size = egui::Vec2::new(1280.0, 840.0);
        run(&mut yt, &mut cfg, vec![], size);
        run(&mut yt, &mut cfg, vec![], size);

        let mut y = 8.0;
        while y < 830.0 {
            let mut x = 8.0;
            while x < 1270.0 {
                let pos = Pos2::new(x, y);
                run(&mut yt, &mut cfg, vec![Event::PointerMoved(pos)], size);
                run(
                    &mut yt,
                    &mut cfg,
                    vec![Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    }],
                    size,
                );
                run(
                    &mut yt,
                    &mut cfg,
                    vec![Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    }],
                    size,
                );
                x += 64.0;
            }
            y += 32.0;
        }
    }
}

#[cfg(test)]
mod v030_tests {
    use crate::config::{AppConfig, TransitionPreset};
    use crate::music_ui::{MusicPickTarget, MusicUi};
    use crate::shorts_ui::ShortsUi;
    use crate::stitch::{build_companion_short_filter, select_companion_short_plan};
    use crate::youtube::{
        generate_offline_seo, parse_youtube_seo_response, raw_tags_char_count,
        title_parrots_filename, YOUTUBE_TAGS_MAX_CHARS,
    };
    use crate::youtube_ui::YouTubeUi;
    use eframe::egui;
    use std::path::PathBuf;

    #[test]
    fn test_game_aware_seo_titles_and_500_char_tags() {
        let filename = "my_random_clip_2026_final.mp4";
        let seo_4k = generate_offline_seo("Valorant", filename, false, "clutch pvp", "4K");
        assert_eq!(seo_4k.titles.len(), 4);
        for t in &seo_4k.titles {
            assert!(t.is_ascii(), "title must stay ASCII: {t}");
            assert!(!title_parrots_filename(t, filename), "title parroted filename: {t}");
            assert!(t.contains("Valorant"), "title should feature game: {t}");
        }
        let chars_4k = raw_tags_char_count(&seo_4k.tags_csv, false);
        assert!(chars_4k <= YOUTUBE_TAGS_MAX_CHARS, "tags exceeded 500 chars: {chars_4k}");
        assert!(chars_4k >= 300, "tags should pack well toward 500 chars, got {chars_4k}");
        assert!(seo_4k.tags_csv.contains("valorant gameplay"));
        assert!(seo_4k.tags_csv.contains("valorant 4k"));

        let seo_short = generate_offline_seo("Helldivers 2", filename, true, "", "");
        assert_eq!(seo_short.titles.len(), 4);
        assert!(seo_short.titles.iter().any(|t| t.contains("#Shorts")));
        assert!(seo_short.tags_csv.contains("helldivers 2 shorts"));
        assert!(raw_tags_char_count(&seo_short.tags_csv, true) <= YOUTUBE_TAGS_MAX_CHARS);

        // Parser must reject filename-parroting AI titles and strip CJK/non-ASCII
        let raw_ai = r#"{"titles": ["my random clip final", "Unbelievable 1v4 Clutch in Valorant", "漢字テスト"], "tags": "valorant, valorant clutch, 漢字, valorant"}"#;
        let parsed = parse_youtube_seo_response(raw_ai, "Valorant", filename, false, "", "1080p")
            .expect("should parse AI SEO JSON");
        assert!(parsed.used_ai);
        assert_eq!(parsed.titles.len(), 4);
        assert!(parsed.titles[0].contains("Unbelievable 1v4 Clutch"));
        for t in &parsed.titles {
            assert!(t.is_ascii());
            assert!(!title_parrots_filename(t, filename));
        }
        assert!(parsed.tags_csv.is_ascii());
        assert!(raw_tags_char_count(&parsed.tags_csv, false) <= YOUTUBE_TAGS_MAX_CHARS);
    }

    #[test]
    fn test_app_config_v030_backwards_compat() {
        let old_json = r#"{"youtube_default_category":"20","youtube_default_privacy":"private"}"#;
        let cfg: AppConfig = serde_json::from_str(old_json).expect("old config should deserialize");
        assert_eq!(cfg.youtube_game, "");
        assert!(!cfg.render_companion_short);
        assert_eq!(cfg.companion_short_max_secs, 120);

        let mut cfg2 = cfg;
        cfg2.youtube_game = "Minecraft".to_string();
        cfg2.render_companion_short = true;
        cfg2.companion_short_max_secs = 90;
        let roundtrip: AppConfig =
            serde_json::from_str(&serde_json::to_string(&cfg2).unwrap()).unwrap();
        assert_eq!(roundtrip.youtube_game, "Minecraft");
        assert!(roundtrip.render_companion_short);
        assert_eq!(roundtrip.companion_short_max_secs, 90);
    }

    #[test]
    fn test_companion_short_plan_and_filtergraph_shared_music() {
        let durs = vec![25.0, 12.0, 30.0, 18.0];
        let offline = select_companion_short_plan(&durs, None, 60.0);
        assert!(!offline.is_empty());
        let indices: Vec<usize> = offline.iter().map(|x| x.0).collect();
        // Distinct from main video order [0, 1, 2, 3]
        assert_ne!(indices, vec![0, 1, 2, 3]);
        assert_eq!(indices[0], 1, "punchy ~12s clip should open the offline Short");
        let total: f64 = offline.iter().map(|x| x.1).sum();
        assert!(total <= 60.01, "companion Short exceeded 60s budget: {total}");

        let ai_plan = select_companion_short_plan(&durs, Some(&[2, 0, 3, 1]), 50.0);
        assert_eq!(ai_plan[0].0, 2);
        assert_eq!(ai_plan[1].0, 0);
        let ai_total: f64 = ai_plan.iter().map(|x| x.1).sum();
        assert!(ai_total <= 50.01);

        let specs = vec![(1920, 1080, true, 12.0), (1920, 1080, true, 18.0)];
        let (fc, v_out, a_out, dur) = build_companion_short_filter(
            &specs,
            60,
            TransitionPreset::QuickFade,
            0.35,
            true,
            Some(2),
        );
        assert!(fc.contains("scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920"));
        assert!(fc.contains("[2:a:0]"));
        assert!(fc.contains("amix=inputs=2"));
        assert_eq!(v_out, "[sxv1]");
        assert_eq!(a_out.as_deref(), Some("[saout]"));
        assert!(dur > 29.0 && dur < 30.0);
    }

    #[test]
    fn test_shorts_compiled_video_defaults_game_audio_off() {
        let out_dir = PathBuf::from("/tmp/videos/_compiled");
        assert!(ShortsUi::is_compiled_video_path(
            &PathBuf::from("/tmp/videos/_compiled/montage_2026.mp4"),
            &out_dir
        ));
        assert!(ShortsUi::is_compiled_video_path(
            &PathBuf::from("/other/_compiled/clip.mp4"),
            &out_dir
        ));
        assert!(!ShortsUi::is_compiled_video_path(
            &PathBuf::from("/tmp/videos/raw_clip_01.mp4"),
            &out_dir
        ));
    }

    #[test]
    fn test_headless_ui_v030_smoke_across_youtube_music_shorts() {
        let ctx = egui::Context::default();
        let mut cfg = AppConfig::default();
        cfg.youtube_default_category = "20".to_string();
        cfg.youtube_game = "Rocket League".to_string();
        cfg.youtube_client_id = "secret-client-id-123".to_string();
        cfg.youtube_client_secret = "secret-client-sec-456".to_string();

        let mut yt = YouTubeUi::new();
        let mut music = MusicUi::new();
        music.pick_target = Some(MusicPickTarget::Shorts);
        let mut shorts = ShortsUi::new();
        let tools = crate::ffmpeg::Tools {
            ffmpeg: None,
            ffprobe: None,
            ffplay: None,
        };

        for size in [egui::vec2(960.0, 640.0), egui::vec2(1280.0, 840.0)] {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            let _ = ctx.run(raw.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = yt.ui(ui, ctx, &mut cfg, &[], &[]);
                });
            });
            let _ = ctx.run(raw.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut vol = 45u8;
                    let mut muted = false;
                    let mut curated = true;
                    let _ = music.ui(
                        ui,
                        &std::env::temp_dir(),
                        None,
                        None,
                        None,
                        Some(120.0),
                        &mut vol,
                        &mut muted,
                        &mut curated,
                    );
                });
            });
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = shorts.ui(
                        ui,
                        ctx,
                        &tools,
                        &cfg,
                        crate::ffmpeg::EncoderKind::Libx264,
                        false,
                        String::new(),
                        45,
                        false,
                    );
                });
            });
        }
    }

    #[test]
    fn test_archive_recursive_scan_and_subfolders() {
        use crate::library::{
            count_archive_clips, list_archive_subfolders, scan_archive_clips, ALL_ARCHIVE_LABEL,
            ARCHIVE_TOP_LEVEL_LABEL,
        };

        let tmp = std::env::temp_dir().join(format!("clipfarm_archive_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let arch = tmp.join("_used");
        let sub_a = arch.join("2026-12-20");
        let sub_nested = arch.join("2026-12-21").join("session_2");
        let dot_dir = arch.join(".hidden");
        std::fs::create_dir_all(&sub_a).unwrap();
        std::fs::create_dir_all(&sub_nested).unwrap();
        std::fs::create_dir_all(&dot_dir).unwrap();

        std::fs::write(arch.join("top_kill.mp4"), b"vid").unwrap();
        std::fs::write(arch.join("notes.txt"), b"ignore").unwrap();
        std::fs::write(sub_a.join("fight1.mkv"), b"vid").unwrap();
        std::fs::write(sub_a.join("thumb.jpg"), b"ignore").unwrap();
        std::fs::write(sub_nested.join("boss_kill.mov"), b"vid").unwrap();
        std::fs::write(dot_dir.join("secret.mp4"), b"ignore").unwrap();

        assert_eq!(count_archive_clips(&arch), 3);

        let subs = list_archive_subfolders(&arch);
        assert!(subs.contains(&"2026-12-20".to_string()));
        assert!(subs.contains(&"2026-12-21".to_string()));
        assert!(subs.contains(&"2026-12-21/session_2".to_string()));
        assert!(!subs.iter().any(|s| s.contains(".hidden")));

        let all = scan_archive_clips(&arch, ALL_ARCHIVE_LABEL);
        assert_eq!(all.len(), 3);
        let names: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"top_kill.mp4"));
        assert!(names.contains(&"fight1.mkv"));
        assert!(names.contains(&"boss_kill.mov"));
        let nested_entry = all.iter().find(|c| c.name == "boss_kill.mov").unwrap();
        assert_eq!(nested_entry.subfolder, "2026-12-21/session_2");

        let top = scan_archive_clips(&arch, ARCHIVE_TOP_LEVEL_LABEL);
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].name, "top_kill.mp4");

        let only_sub = scan_archive_clips(&arch, "2026-12-21");
        assert_eq!(only_sub.len(), 1);
        assert_eq!(only_sub[0].name, "boss_kill.mov");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_beat_synced_kill_window_math() {
        use crate::stitch::{climax_trim_window, compute_beat_window_secs, DEFAULT_KILL_WINDOW_SECS};

        // 120 BPM: 4 beats = 2.0s, 8 beats = 4.0s, 16 beats = 8.0s
        assert!((compute_beat_window_secs(Some(120.0), 4) - 2.0).abs() < 1e-6);
        assert!((compute_beat_window_secs(Some(120.0), 8) - 4.0).abs() < 1e-6);
        assert!((compute_beat_window_secs(Some(120.0), 16) - 8.0).abs() < 1e-6);

        // 128 BPM, 8 beats = 3.75s
        assert!((compute_beat_window_secs(Some(128.0), 8) - 3.75).abs() < 1e-6);

        // Missing or invalid BPM falls back cleanly to DEFAULT_KILL_WINDOW_SECS (3.5s)
        assert!((compute_beat_window_secs(None, 8) - DEFAULT_KILL_WINDOW_SECS).abs() < 1e-6);
        assert!((compute_beat_window_secs(Some(0.0), 8) - DEFAULT_KILL_WINDOW_SECS).abs() < 1e-6);
        assert!((compute_beat_window_secs(Some(f64::NAN), 8) - DEFAULT_KILL_WINDOW_SECS).abs() < 1e-6);

        // Middle of clip: 65% lead-in, 35% aftermath
        let (s, e) = climax_trim_window(10.0, 30.0, 4.0);
        assert!((s - 7.4).abs() < 1e-6, "got start={s}");
        assert!((e - 11.4).abs() < 1e-6, "got end={e}");

        // Near start of clip: clamps cleanly to [0.0, window]
        let (s, e) = climax_trim_window(0.5, 20.0, 4.0);
        assert!((s - 0.0).abs() < 1e-6);
        assert!((e - 4.0).abs() < 1e-6);

        // Near end of clip: clamps cleanly to [clip_dur - window, clip_dur]
        let (s, e) = climax_trim_window(19.5, 20.0, 4.0);
        assert!((s - 16.0).abs() < 1e-6);
        assert!((e - 20.0).abs() < 1e-6);

        // Clip shorter than window: keeps full clip [0.0, clip_dur]
        let (s, e) = climax_trim_window(1.2, 2.5, 4.0);
        assert!((s - 0.0).abs() < 1e-6);
        assert!((e - 2.5).abs() < 1e-6);
    }

    #[test]
    fn test_archive_mode_disables_move_to_archive() {
        use crate::config::{OutputPreset, TransitionPreset};
        use crate::ffmpeg::EncoderKind;
        use crate::stitch::{effective_move_to_archive, KillMontageConfig, StitchJob};
        use std::path::PathBuf;

        // Archive mode always forces move_to_archive = false even when user config is true
        assert!(!effective_move_to_archive(true, true));
        assert!(!effective_move_to_archive(true, false));

        // Active mode respects user config
        assert!(effective_move_to_archive(false, true));
        assert!(!effective_move_to_archive(false, false));

        // Verify StitchJob constructed in Archive mode carries move_to_archive = false
        let job = StitchJob {
            ffmpeg: PathBuf::from("ffmpeg"),
            ffprobe: PathBuf::from("ffprobe"),
            segments: Vec::new(),
            clips_root: PathBuf::from("/clips"),
            output_dir: PathBuf::from("/clips/_compiled"),
            archive_dir: PathBuf::from("/clips/_used"),
            output_preset: OutputPreset::Original,
            crop_ultrawide_16_9: false,
            encoder: EncoderKind::Libx264,
            transition: TransitionPreset::InstantCut,
            transition_dur: 0.4,
            outro_secs: 0,
            mute_game_audio: false,
            music_path: None,
            move_to_archive: effective_move_to_archive(true, true),
            output_label: "archive_clips_montage".to_string(),
            render_companion_short: false,
            companion_short_max_secs: 120,
            companion_short_ai: None,
            kill_montage: Some(KillMontageConfig {
                beats_per_cut: 8,
                known_bpm: Some(128.0),
            }),
            chapter_config: Default::default(),
            game_audio_volume: 1.0,
            music_volume: 0.35,
            audio_normalize_enabled: true,
            cancel: None,
        };
        assert!(!job.move_to_archive);
        assert_eq!(job.kill_montage.as_ref().unwrap().beats_per_cut, 8);
    }
}

#[cfg(test)]
mod v041_preview_tests {
    use crate::music::{ffplay_stderr_indicates_error, summarize_ffplay_error, PreviewPlayer};
    use std::path::{Path, PathBuf};

    /// Regression: v0.3.0 wrapped the Music tab in an outer ScrollArea and re-declared
    /// preview_toggle, download_track_req, copy_text, delete_req and reveal_req inside it.
    /// The inner copies shadowed the outer ones that the handlers read, so online "Preview",
    /// local "Play", Download, Credit, Show and Delete silently did nothing.
    #[test]
    fn test_music_ui_request_vars_declared_once() {
        let src = include_str!("music_ui.rs");
        for var in [
            "preview_toggle",
            "download_track_req",
            "copy_text",
            "delete_req",
            "reveal_req",
            "use_req",
            "use_short_req",
        ] {
            let needle = format!("let mut {var}");
            let count = src.matches(&needle).count();
            assert_eq!(count, 1, "{var} must be declared exactly once in music_ui.rs (found {count}); a second declaration shadows the handler's variable");
        }
        assert!(src.contains("preview_toggle = Some((t.audio_url.clone(), t.title.clone()))"));
        assert!(src.contains("preview_toggle = Some((key.clone(), t.file_name.clone()))"));
        assert!(src.contains("if let Some((target, label)) = preview_toggle"));
    }

    #[test]
    fn test_ffplay_stderr_error_detection() {
        // ffplay exits 0 on these, so stderr is the only signal.
        assert!(ffplay_stderr_indicates_error(
            "C:\\music\\missing.mp3: No such file or directory\n"
        ));
        assert!(ffplay_stderr_indicates_error(
            "[mp3 @ 000] Failed to find two consecutive MPEG audio frames.\nbad.mp3: Invalid data found when processing input\n"
        ));
        assert!(ffplay_stderr_indicates_error(
            "https://example.com/a.mp3: Server returned 403 Forbidden (access denied)\n"
        ));
        assert!(!ffplay_stderr_indicates_error(""));
        assert!(!ffplay_stderr_indicates_error("   \n"));
    }

    #[test]
    fn test_summarize_ffplay_error_messages() {
        let msg = summarize_ffplay_error(
            "/some/dir/My Song.mp3",
            "[mp3 @ 0x1] Failed to find two consecutive MPEG audio frames.\n/some/dir/My Song.mp3: Invalid data found when processing input\n",
            Some(0),
        );
        assert!(msg.starts_with("Couldn't play preview of My Song.mp3:"), "{msg}");
        assert!(msg.contains("Invalid data"), "{msg}");
        assert!(!msg.contains("/some/dir"), "local directory should not leak into the message: {msg}");

        let url = summarize_ffplay_error("https://example.com/track.mp3", "", Some(1));
        assert!(url.contains("https://example.com/track.mp3"), "{url}");
        assert!(url.contains("code 1"), "{url}");
    }

    /// Waits briefly for an asynchronous playback failure to be recorded.
    fn wait_for_error(p: &mut PreviewPlayer) -> Option<String> {
        for _ in 0..40 {
            let _ = p.playing();
            if let Some(e) = p.take_error() {
                return Some(e);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        None
    }

    fn ffplay() -> Option<PathBuf> {
        crate::ffmpeg::find_tool("ffplay")
    }

    fn make_tone(dir: &Path, name: &str, secs: f64) -> Option<PathBuf> {
        let ffmpeg = crate::ffmpeg::find_tool("ffmpeg")?;
        let out = dir.join(name);
        let st = crate::ffmpeg::cmd_no_window(&ffmpeg)
            .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("sine=frequency=440:duration={secs}"))
            .arg(&out)
            .status()
            .ok()?;
        st.success().then_some(out)
    }

    #[test]
    fn test_preview_player_missing_file_reports_error() {
        let Some(fp) = ffplay() else { return };
        let mut p = PreviewPlayer::new();
        let missing = std::env::temp_dir().join("clipfarm_v041_missing_track.mp3");
        let _ = std::fs::remove_file(&missing);
        let res = p.play_with_volume(&fp, &missing.to_string_lossy(), 45, 0.0);
        // Reported either right at start or asynchronously once ffplay exits.
        let e = match res {
            Err(e) => e,
            Ok(()) => wait_for_error(&mut p).expect("missing file should be reported as an error"),
        };
        assert!(e.contains("Couldn't play preview"), "{e}");
        assert!(p.playing().is_none());
    }

    #[test]
    fn test_preview_player_corrupt_file_reports_error() {
        let Some(fp) = ffplay() else { return };
        let bad = std::env::temp_dir().join("clipfarm_v041_corrupt_track.mp3");
        std::fs::write(&bad, b"this is not audio").unwrap();
        let mut p = PreviewPlayer::new();
        let res = p.play_with_volume(&fp, &bad.to_string_lossy(), 45, 0.0);
        let e = match res {
            Err(e) => e,
            Ok(()) => wait_for_error(&mut p).expect("corrupt file should be reported as an error"),
        };
        p.stop();
        let _ = std::fs::remove_file(&bad);
        assert!(e.contains("Couldn't play preview"), "{e}");
    }

    #[test]
    fn test_preview_player_local_play_volume_and_stop() {
        let Some(fp) = ffplay() else { return };
        let dir = std::env::temp_dir().join("clipfarm v041 preview dir");
        std::fs::create_dir_all(&dir).unwrap();
        let Some(tone) = make_tone(&dir, "tone track.wav", 6.0) else { return };
        let key = tone.to_string_lossy().to_string();
        let mut p = PreviewPlayer::new();
        match p.play_with_volume(&fp, &key, 30, 0.0) {
            Ok(()) => {}
            Err(e) => {
                // Headless CI machines may have no audio device; that must surface as an error, not silence.
                assert!(e.contains("Couldn't play preview"), "{e}");
                return;
            }
        }
        assert_eq!(p.playing().as_deref(), Some(key.as_str()));
        assert!(p.is_active());
        assert!(p.take_error().is_none());
        p.set_volume(60);
        assert_eq!(p.playing().as_deref(), Some(key.as_str()), "volume change should keep the preview playing");
        assert!(p.take_error().is_none());
        p.stop();
        assert!(p.playing().is_none());
        assert!(!p.is_active());
        assert!(p.take_error().is_none());
        p.play_with_volume(&fp, &key, 30, 0.0).expect("restart preview");
        assert_eq!(p.playing().as_deref(), Some(key.as_str()));
        p.stop();
        let _ = std::fs::remove_file(&tone);
    }
}


#[cfg(test)]
mod clean_music_sources_tests {
    use crate::music::*;

    fn mk(title: &str, source: &str, license: &str, instrumental: bool, ai: bool) -> OnlineTrack {
        OnlineTrack {
            id: format!("{source}:{title}"),
            title: title.to_string(),
            artist: "Artist".to_string(),
            duration: 150.0,
            license: license.to_string(),
            license_version: "4.0".to_string(),
            source: source.to_string(),
            audio_url: format!("https://example.com/{}.mp3", title.replace(' ', "_")),
            filetype: "mp3".to_string(),
            instrumental,
            ai_generated: ai,
            ..Default::default()
        }
    }

    #[test]
    fn defaults_are_instrumental_and_ai_filtered_curated_action() {
        let o = SearchOptions::default();
        assert_eq!(o.source, MusicSource::CuratedAction);
        assert!(o.instrumental_only);
        assert!(o.filter_ai);
        assert_eq!(DEFAULT_PRESET, "Action / Kill Clips");
        assert_eq!(ACTION_PRESETS.len(), 6);
        assert!(ACTION_PRESETS.contains(&"Metal / Hard Rock"));
        assert!(ACTION_PRESETS.contains(&"Synthwave"));
        assert!(ACTION_PRESETS.contains(&"Fast Electronic"));
        assert!(ACTION_PRESETS.contains(&"Epic / Boss"));
        assert!(ACTION_PRESETS.contains(&"Phonk / Bass"));
        for s in MusicSource::ALL {
            let l = s.label().to_ascii_lowercase();
            assert!(!l.contains("archive"), "{l}");
            assert!(!l.contains("public domain"), "{l}");
        }
    }

    #[test]
    fn preset_queries_target_action_vibes() {
        let a = preset_plan("Action / Kill Clips");
        assert!(a.oga_terms.iter().any(|t| t == "action"));
        assert!(a.jamendo_terms.iter().any(|t| t == "action"));
        assert!(a.inc_collections.iter().any(|c| c == "33"), "Incompetech Action collection");
        assert!(a.prefer_fast);
        let m = preset_plan("Metal / Hard Rock");
        assert!(m.oga_terms.iter().any(|t| t == "metal"));
        assert!(m.inc_collections.iter().any(|c| c == "26"), "Incompetech Rock Harder");
        let s = preset_plan("Synthwave");
        assert!(s.oga_terms.iter().any(|t| t == "synthwave"));
        let p = preset_plan("Phonk / Bass");
        assert!(p.oga_terms.iter().any(|t| t == "phonk"));
        let e = preset_plan("Epic / Boss");
        assert!(e.oga_terms.iter().any(|t| t == "boss"));
        let f = preset_plan("Fast Electronic");
        assert!(f.oga_terms.iter().any(|t| t == "electronic"));
        // Free text passes through.
        let c = preset_plan("Chase Scene");
        assert_eq!(c.oga_terms, vec!["Chase Scene".to_string()]);
        assert!(c.inc_words.contains(&"chase".to_string()));
    }

    #[test]
    fn clean_filters_drop_vocals_ai_and_uncurated_archive_uploads() {
        let pool = vec![
            mk("Metalmania", "Incompetech", "by", true, false),
            mk("Boss Battle #6 Metal", "OpenGameArt", "cc0", true, false),
            mk("So Metal It Hurts", "Jamendo", "by", true, false),
            mk("Sung Metal", "Jamendo", "by", false, false),
            mk("AI Vocal Gibberish", "Jamendo", "by", false, true),
            mk("AI Instrumental", "OpenGameArt", "cc0", true, true),
            // Uncurated Internet Archive uploads mislabeled public domain (Death, Amon Amarth, ...)
            mk("The Sound of Perseverance", "Internet Archive", "cc0", true, false),
            mk("Jomsviking", "Internet Archive", "cc0", true, false),
            mk("Metal hit with metal bar resonance", "Openverse", "by", true, false),
            mk("Finish Line", "ccMixter", "by", true, false),
        ];
        let kept = apply_clean_filters(pool.clone(), &SearchOptions::default());
        let titles: Vec<&str> = kept.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["Metalmania", "Boss Battle #6 Metal", "So Metal It Hurts"]);
        assert!(kept.iter().all(|t| is_clean_source(&t.source)));
        assert!(!kept.iter().any(|t| t.audio_url.contains("archive.org")));

        // Turning Instrumental Only off still never brings back archive uploads or AI tracks.
        let o = SearchOptions { instrumental_only: false, ..Default::default() };
        let kept = apply_clean_filters(pool.clone(), &o);
        assert!(kept.iter().any(|t| t.title == "Sung Metal"));
        assert!(!kept.iter().any(|t| t.source == "Internet Archive" || t.ai_generated));

        // Turning AI filter off still keeps vocals hidden and archive uploads out.
        let o = SearchOptions { filter_ai: false, ..Default::default() };
        let kept = apply_clean_filters(pool, &o);
        assert!(kept.iter().any(|t| t.title == "AI Instrumental"));
        assert!(!kept.iter().any(|t| !t.instrumental || t.source == "Internet Archive"));
    }

    #[test]
    fn jamendo_via_openverse_uses_jamendo_instrumental_tags() {
        let json = r#"{"results":[
          {"id":"a","title":"So Metal It Hurts","creator":"Daniel Bautista","duration":281000,"license":"by","license_version":"3.0","url":"https://prod-1.storage.jamendo.com/?trackid=1374950&format=mp32","foreign_landing_url":"https://www.jamendo.com/track/1374950","source":"jamendo","tags":[{"name":"guitar"},{"name":"instrumental"},{"name":"speed_veryhigh"}]},
          {"id":"b","title":"Metal Child","creator":"Avenger Kills","duration":275000,"license":"by","url":"https://prod-1.storage.jamendo.com/?trackid=1813076&format=mp32","source":"jamendo","tags":[{"name":"male"},{"name":"vocal"}]},
          {"id":"c","title":"Untagged Song","creator":"X","duration":200000,"license":"by","url":"https://prod-1.storage.jamendo.com/?trackid=1&format=mp32","source":"jamendo","tags":[{"name":"speed_high"}]},
          {"id":"d","title":"Metal hit with metal bar resonance","creator":"jorickhoofd","duration":936,"license":"by","url":"https://cdn.freesound.org/previews/160/160045_2888453-hq.mp3","source":"freesound","tags":[{"name":"instrumental"}]},
          {"id":"e","title":"Neon Drive (made with Suno)","creator":"Someone","duration":180000,"license":"by","url":"https://prod-1.storage.jamendo.com/?trackid=2200000&format=mp32","source":"jamendo","tags":[{"name":"instrumental"}]}
        ]}"#;
        let t = parse_openverse_jamendo(json).unwrap();
        assert_eq!(t.len(), 4, "Freesound results are dropped");
        assert!(t.iter().all(|x| x.source == "Jamendo"));
        assert!(t[0].instrumental && !t[0].ai_generated);
        assert_eq!(t[0].duration, 281.0);
        assert!(!t[1].instrumental, "vocal-tagged track");
        assert!(!t[2].instrumental, "no instrumental tag => not treated as instrumental");
        assert!(t[3].ai_generated, "Suno mention");
        let kept = apply_clean_filters(t, &SearchOptions::default());
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].title, "So Metal It Hurts");
        let url = jamendo_search_url("action", 1);
        assert!(url.contains("source=jamendo"));
        assert!(url.contains("category=music"));
    }

    #[test]
    fn opengameart_search_and_detail_parsing() {
        let search = r#"<div class="views-row views-row-1 views-row-odd art-previews-inline">
<div class="field field-name-title"><span class="art-preview-title"><a href="/content/boss-battle-6-metal">Boss Battle #6 Metal</a></span></div>
<div class='play-button' data-ogg-url='https://opengameart.org/sites/default/files/audio_preview/Boss%20Battle%206%20Metal%20V1%20Preview_0.mp3.ogg' data-mp3-url='https://opengameart.org/sites/default/files/Boss%20Battle%206%20Metal%20V1%20Preview_0.mp3'></div></div>
<div class="views-row views-row-2 views-row-even art-previews-inline">
<div class="field field-name-title"><span class="art-preview-title"><a href="/content/fight-them-until-we-cant">Fight Them Until We Can&#039;t</a></span></div>
<div class='play-button' data-mp3-url='https://opengameart.org/sites/default/files/Zander%20Noriega%20-%20Fight%20Them%20Until%20We%20Cant.mp3'></div></div>"#;
        let hits = parse_oga_search(search);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Boss Battle #6 Metal");
        assert_eq!(hits[0].path, "/content/boss-battle-6-metal");
        assert!(hits[0].preview_url.ends_with("Preview_0.mp3"));
        assert_eq!(hits[1].title, "Fight Them Until We Can't");

        let page = r#"<div class="field field-name-author-submitter field-type-ds field-label-above"><div class="field-label">Author:&nbsp;</div><div class="field-items"><div class="field-item even"><span class='username'><a href="/users/nene">nene</a></span></div></div></div><div class="field field-name-post-date field-type-ds field-label-hidden"><div class="field-items"><div class="field-item even">Friday, June 21, 2019 - 02:16</div></div></div><div class="field field-name-field-art-type"><div class="field-label">Art Type:&nbsp;</div></div><div class="field field-name-field-art-tags field-type-taxonomy-term-reference field-label-above"><div class="field-label">Tags:&nbsp;</div><div class="field-items"><div class="field-item even"><a href="/x">boss battle</a></div><div class="field-item"><a href="/y">metal</a></div></div></div><div class="field field-name-field-art-licenses field-type-taxonomy-term-reference field-label-above"><div class="field-label">License(s):&nbsp;</div><div class="field-items"><div class="field-item even"><a href="/l">CC0</a></div></div></div><div class="field field-name-field-art-files field-type-file field-label-above"><div class="field-label">File(s):&nbsp;</div><div class="field-items"><div class="field-item even"><span class="file"><a href="https://opengameart.org/sites/default/files/Boss%20Battle%206%20Metal%20V1.wav">Boss Battle 6 Metal V1.wav</a></span></div></div></div>"#;
        let d = parse_oga_detail(page);
        assert_eq!(d.author, "nene");
        assert_eq!(d.year, Some(2019));
        assert_eq!(d.licenses, "CC0");
        assert!(d.tags.contains("metal"));
        assert_eq!(d.files, vec!["https://opengameart.org/sites/default/files/Boss%20Battle%206%20Metal%20V1.wav".to_string()]);

        assert_eq!(oga_safe_license("CC0"), Some(("cc0".into(), "1.0".into())));
        assert_eq!(oga_safe_license("CC-BY 3.0"), Some(("by".into(), "3.0".into())));
        assert_eq!(oga_safe_license("OGA-BY 4.0 CC-BY 4.0"), Some(("by".into(), "4.0".into())));
        assert_eq!(oga_safe_license("CC-BY-SA 3.0"), None);
        assert_eq!(oga_safe_license("GPL 3.0"), None);
        assert_eq!(oga_safe_license("CC-BY-SA 3.0 CC0"), Some(("cc0".into(), "1.0".into())));

        let files = vec![
            "https://opengameart.org/sites/default/files/big%20boss%202%20drums%20only.ogg".to_string(),
            "https://opengameart.org/sites/default/files/big%20boss%202.ogg".to_string(),
            "https://opengameart.org/sites/default/files/big_boss_2_0.wav".to_string(),
        ];
        assert_eq!(oga_pick_file(&files, "").unwrap(), files[1]);
        let url = oga_search_url("metal", 0);
        assert!(url.contains("field_art_licenses_tid%5B%5D=4"), "CC0");
        assert!(url.contains("field_art_licenses_tid%5B%5D=17981"), "CC-BY 4.0");
        assert!(url.contains("field_art_type_tid%5B%5D=12"), "Music only");
    }

    #[test]
    fn incompetech_plan_ranks_fast_action_and_flags_vocals() {
        let json = r#"[
          {"title":"Metalmania","filename":"Metalmania.mp3","length":"00:03:10","instruments":"Electric Guitar, Drum Kit","genre":"19","bpm":"150","description":"Heavy","feel":"Aggressive, Driving","collection":"26"},
          {"title":"Slow Ambient","filename":"Slow.mp3","length":"00:03:00","instruments":"Synth","genre":"7","bpm":"60","description":"","feel":"Relaxed","collection":"35"},
          {"title":"Choir Epic","filename":"Choir.mp3","length":"00:02:00","instruments":"Choir, Percussion","genre":"22","bpm":"130","description":"Action","feel":"Action, Epic","collection":"33"},
          {"title":"Chase","filename":"Chase.mp3","length":"00:02:13","instruments":"Strings","genre":"22","bpm":"148","description":"","feel":"Action, Driving","collection":"33"}
        ]"#;
        let t = parse_incompetech_plan(json, &preset_plan("Action / Kill Clips")).unwrap();
        let titles: Vec<&str> = t.iter().map(|x| x.title.as_str()).collect();
        assert!(!titles.contains(&"Slow Ambient"), "{titles:?}");
        assert!(titles.contains(&"Metalmania") && titles.contains(&"Chase"));
        assert!(t.iter().all(|x| x.source == "Incompetech" && x.license == "by"));
        let choir = t.iter().find(|x| x.title == "Choir Epic").unwrap();
        assert!(!choir.instrumental);
        let mm = t.iter().find(|x| x.title == "Metalmania").unwrap();
        assert!(mm.instrumental);
        assert_eq!(mm.bpm, 150.0);
        assert!(mm.audio_url.starts_with("https://incompetech.com/music/royalty-free/mp3-royaltyfree/"));
    }

    #[test]
    fn ai_and_vocal_and_calm_detection() {
        assert!(mentions_ai("Neon Drive (made with Suno)"));
        assert!(mentions_ai("Track [AI]"));
        assert!(mentions_ai("Song generated by AI"));
        assert!(!mentions_ai("Rain Dance"));
        assert!(!mentions_ai("Airwolf Theme"));
        assert!(mentions_vocals("female vocal pop"));
        assert!(mentions_vocals("Song feat. Someone"));
        assert!(!mentions_vocals("boss battle metal guitars drums"));
        let mut calm = mk("Tragic ambient main menu", "OpenGameArt", "cc0", true, false);
        calm.tags = "action battle".into();
        assert!(is_calm_track(&calm), "calm title wins over tags");
        let battle = mk("Boss Battle Theme", "OpenGameArt", "cc0", true, false);
        assert!(!is_calm_track(&battle));
        assert!(is_pack_title("42 \"Monster RPG 2\" music tracks"));
        assert!(is_pack_title("Free Music Pack"));
        assert!(!is_pack_title("Boss Battle #2 [Symphonic Metal]"));
        assert_eq!(decode_entities("A &amp; B &#039;C&#039; &#x21;"), "A & B 'C' !");
    }

    #[test]
    fn search_never_queries_internet_archive() {
        let src = include_str!("music_sources.rs");
        assert!(!src.contains("archive.org"), "clean sources must not call the Internet Archive");
        assert!(!src.contains("ccmixter"));
        // The public search entry point routes to the clean sources.
        let music = include_str!("music.rs");
        let i = music.find("pub fn search_music(").unwrap();
        let body = &music[i..i + 400];
        assert!(body.contains("search_music_with(query, &SearchOptions::default(), cancel)"));
    }
}


#[cfg(test)]
mod v050_feature_tests {
    use crate::chapters::{
        chapters_sidecar_path, chapters_text_has_short_gap, compute_chapter_timestamps,
        format_chapters_text, format_timestamp, has_short_chapter_gap, load_chapters_sidecar,
        looks_like_datetime_stem, merge_description_with_chapters, parse_chapter_name,
        save_chapters_sidecar, ChapterConfig, ChapterNamingMode,
    };
    use crate::music::{import_audio_from_dir, YOUTUBE_AUDIO_LIBRARY_URL};
    use crate::ollama::{
        ai_cache_key, build_montage_arc, load_ai_score_cache, parse_batch_scores,
        save_ai_score_cache, AiScoreCache, ClipAiScore,
    };
    use std::path::PathBuf;

    #[test]
    fn chapter_naming_modes_and_datetime_safety() {
        let hyphen_target = PathBuf::from("Pilot_One-Target.Name-With-Hyphen-Sol.mp4");
        let simple_target = PathBuf::from("Pilot_One-RivalAce-Sol.mp4");
        let obs_date = PathBuf::from("2026-12-26 14-22-10.mkv");
        let replay_date = PathBuf::from("Replay_2026-12-26_14-22-10.mp4");
        let single_dash = PathBuf::from("Boss_Fight-Final.mp4");

        assert!(looks_like_datetime_stem("2026-12-26 14-22-10"));
        assert!(looks_like_datetime_stem("Replay_2026-12-26_14-22-10"));
        assert!(!looks_like_datetime_stem("Pilot_One-Target.Name-With-Hyphen-Sol"));

        let auto_cfg = ChapterConfig::default();
        assert_eq!(parse_chapter_name(&hyphen_target, &auto_cfg), "Target.Name-With-Hyphen");
        assert_eq!(parse_chapter_name(&simple_target, &auto_cfg), "RivalAce");
        assert_eq!(parse_chapter_name(&obs_date, &auto_cfg), "2026-12-26 14-22-10");
        assert_eq!(parse_chapter_name(&replay_date, &auto_cfg), "Replay 2026-12-26 14-22-10");
        assert_eq!(parse_chapter_name(&single_dash, &auto_cfg), "Boss Fight-Final");

        let cmdr_loc_cfg = ChapterConfig {
            mode: ChapterNamingMode::MiddleSegment,
            prefix: "CMDR ".to_string(),
            include_location: true,
        };
        assert_eq!(
            parse_chapter_name(&hyphen_target, &cmdr_loc_cfg),
            "CMDR Target.Name-With-Hyphen (Sol)"
        );

        let filename_cfg = ChapterConfig {
            mode: ChapterNamingMode::Filename,
            prefix: String::new(),
            include_location: false,
        };
        assert_eq!(
            parse_chapter_name(&simple_target, &filename_cfg),
            "Pilot One-RivalAce-Sol"
        );
    }

    #[test]
    fn chapter_timestamps_normal_xfade_beat_and_hours() {
        let cfg = ChapterConfig::default();
        let clips = vec![
            (PathBuf::from("Pilot_One-RivalAce-Sol.mp4"), 14.0),
            (PathBuf::from("Pilot_One-Target.Name-With-Hyphen-Sol.mp4"), 48.0),
            (PathBuf::from("Pilot_One-ViperNine-Achenar.mp4"), 20.0),
        ];

        // Instant cuts (no overlap)
        let (entries, total) = compute_chapter_timestamps(&clips, false, 0.4, &cfg);
        assert_eq!(entries.len(), 3);
        assert!((entries[0].start_secs - 0.0).abs() < 1e-6);
        assert!((entries[1].start_secs - 14.0).abs() < 1e-6);
        assert!((entries[2].start_secs - 62.0).abs() < 1e-6);
        assert!((total - 82.0).abs() < 1e-6);
        assert!(!has_short_chapter_gap(&entries, total));
        let formatted = format_chapters_text(&entries, total);
        assert_eq!(
            formatted,
            "0:00 RivalAce\n0:14 Target.Name-With-Hyphen\n1:02 ViperNine"
        );

        // Crossfade overlaps subtract transition duration from subsequent starts
        let (xf_entries, xf_total) = compute_chapter_timestamps(&clips, true, 1.0, &cfg);
        assert!((xf_entries[0].start_secs - 0.0).abs() < 1e-6);
        assert!((xf_entries[1].start_secs - 13.0).abs() < 1e-6);
        assert!((xf_entries[2].start_secs - 60.0).abs() < 1e-6);
        assert!((xf_total - 80.0).abs() < 1e-6);

        // Beat-synced short clips (< 10s warning detection)
        let short_clips = vec![
            (PathBuf::from("Pilot_One-Alpha-Sol.mp4"), 3.75),
            (PathBuf::from("Pilot_One-Bravo-Sol.mp4"), 3.75),
        ];
        let (s_entries, s_total) = compute_chapter_timestamps(&short_clips, false, 0.0, &cfg);
        assert!(has_short_chapter_gap(&s_entries, s_total));
        let s_text = format_chapters_text(&s_entries, s_total);
        assert!(chapters_text_has_short_gap(&s_text));

        // Hour-long formatting
        assert_eq!(format_timestamp(0.0, true), "0:00:00");
        assert_eq!(format_timestamp(3665.0, true), "1:01:05");
        assert_eq!(format_timestamp(65.0, false), "1:05");
    }

    #[test]
    fn chapter_sidecar_roundtrip_and_description_merge() {
        let dir = std::env::temp_dir().join(format!("clipfarm_ch_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let vid = dir.join("montage_20261226.mp4");
        let text = "0:00 RivalAce\n0:14 Target.Name-With-Hyphen";

        let sidecar = save_chapters_sidecar(&vid, text).unwrap();
        assert_eq!(sidecar, chapters_sidecar_path(&vid));
        assert!(sidecar.file_name().unwrap().to_string_lossy().ends_with(".chapters.txt"));
        assert_eq!(load_chapters_sidecar(&vid).as_deref(), Some(text));

        let merged = merge_description_with_chapters("Epic highlights!", text, true);
        assert!(merged.contains("Epic highlights!"));
        assert!(merged.contains("Chapters:\n0:00 RivalAce"));
        // Re-merging must not duplicate
        let merged_again = merge_description_with_chapters(&merged, text, true);
        assert_eq!(merged, merged_again);
        // Toggle off omits chapters
        assert_eq!(
            merge_description_with_chapters("Epic highlights!", text, false),
            "Epic highlights!"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batched_ai_score_parser_handles_arrays_objects_and_think_tags() {
        let raw_obj = r#"<think>analyzing 4 clips</think>
{"scores": [
  {"clip": 1, "action": 9, "boom": true, "clarity": 8, "tag": "close-range kill"},
  {"clip": 2, "action": 4, "boom": false, "clarity": 7, "tag": "approach"},
  {"clip": 3, "action": 10, "boom": true, "clarity": 10, "tag": "massive explosion"},
  {"clip": 4, "action": 6, "boom": false, "clarity": 6, "tag": "dogfight"}
]}"#;
        let parsed = parse_batch_scores(raw_obj, 4);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].as_ref().unwrap().action_score, 9.0);
        assert!(parsed[0].as_ref().unwrap().has_kill_or_explosion);
        assert_eq!(parsed[1].as_ref().unwrap().action_score, 4.0);
        assert!(!parsed[1].as_ref().unwrap().has_kill_or_explosion);
        assert_eq!(parsed[2].as_ref().unwrap().tag, "massive explosion");

        // Bare JSON array also works
        let raw_arr = r#"[{"clip": 1, "action": 7, "boom": false, "clarity": 8, "tag": "chase"}, {"clip": 2, "action": 9, "boom": true, "clarity": 9, "tag": "kill"}]"#;
        let parsed2 = parse_batch_scores(raw_arr, 2);
        assert!(parsed2[0].is_some());
        assert!(parsed2[1].is_some());
        assert!(parsed2[1].as_ref().unwrap().has_kill_or_explosion);
    }

    #[test]
    fn ai_score_cache_key_invalidation_and_roundtrip() {
        let dir = std::env::temp_dir().join(format!("clipfarm_aicache_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache_file = dir.join("clipfarm_ai_cache.json");
        let clip = dir.join("Pilot_One-RivalAce-Sol.mp4");
        std::fs::write(&clip, b"dummy").unwrap();

        let k1 = ai_cache_key(&clip, 1000, 1700000000, "qwen2.5vl:7b");
        let k_size = ai_cache_key(&clip, 2000, 1700000000, "qwen2.5vl:7b");
        let k_mtime = ai_cache_key(&clip, 1000, 1700000999, "qwen2.5vl:7b");
        let k_model = ai_cache_key(&clip, 1000, 1700000000, "qwen3-vl:8b");
        assert_ne!(k1, k_size);
        assert_ne!(k1, k_mtime);
        assert_ne!(k1, k_model);

        let mut cache = AiScoreCache::new();
        let score = ClipAiScore {
            action_score: 9.0,
            has_kill_or_explosion: true,
            visual_clarity: 8.5,
            tag: "big boom".to_string(),
        };
        cache.insert(k1.clone(), score.clone());
        save_ai_score_cache(&cache_file, &cache).unwrap();

        let loaded = load_ai_score_cache(&cache_file);
        assert_eq!(loaded.get(&k1), Some(&score));
        assert!(loaded.get(&k_model).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn montage_arc_orders_all_40_clips_with_top_hook_and_strong_finale() {
        let mut items: Vec<(ClipAiScore, f32)> = Vec::new();
        for i in 0..40usize {
            let action = match i {
                17 => 10.0, // strongest overall hook
                33 => 9.8,  // huge explosion finale
                _ => 3.0 + ((i * 7) % 6) as f32,
            };
            let boom = i == 17 || i == 33 || (i % 5 == 0);
            let clarity = if i == 17 || i == 33 { 9.5 } else { 6.0 };
            let ff = if i == 17 || i == 33 { 0.95 } else { 0.3 + (i % 4) as f32 * 0.1 };
            items.push((
                ClipAiScore {
                    action_score: action,
                    has_kill_or_explosion: boom,
                    visual_clarity: clarity,
                    tag: format!("clip_{i}"),
                },
                ff,
            ));
        }

        let order = build_montage_arc(&items);
        assert_eq!(order.len(), 40, "must preserve all 40 clips (no 12-clip cap)");
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..40).collect::<Vec<_>>(), "must be a valid permutation of 0..40");
        assert_eq!(order[0], 17, "strongest hook must be first");
        assert_eq!(order[39], 33, "biggest explosion finale must be last");
    }

    #[test]
    fn downloads_audio_import_filters_and_deduplicates() {
        assert_eq!(YOUTUBE_AUDIO_LIBRARY_URL, "https://www.youtube.com/audiolibrary");

        let root = std::env::temp_dir().join(format!("clipfarm_dl_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dl = root.join("Downloads");
        let music = root.join("_music");
        std::fs::create_dir_all(&dl).unwrap();
        std::fs::create_dir_all(&music).unwrap();

        std::fs::write(dl.join("Fast_Metal_Track.mp3"), b"mp3data").unwrap();
        std::fs::write(dl.join("Boss_Theme.WAV"), b"wavdata").unwrap();
        std::fs::write(dl.join("notes.txt"), b"not audio").unwrap();
        std::fs::write(dl.join("screenshot.png"), b"not audio").unwrap();
        // Pre-existing track in _music
        std::fs::write(dl.join("Already_Here.mp3"), b"dup").unwrap();
        std::fs::write(music.join("Already_Here.mp3"), b"existing").unwrap();

        let first = import_audio_from_dir(&dl, &music);
        assert!(first.errors.is_empty());
        assert_eq!(first.imported.len(), 2);
        assert_eq!(first.skipped_existing, 1);
        assert!(music.join("Fast_Metal_Track.mp3").is_file());
        assert!(music.join("Boss_Theme.wav").is_file());
        assert!(!music.join("notes.txt").exists());
        assert!(!music.join("screenshot.png").exists());
        // Existing file was not overwritten
        assert_eq!(std::fs::read(music.join("Already_Here.mp3")).unwrap(), b"existing");

        // Second click skips everything cleanly
        let second = import_audio_from_dir(&dl, &music);
        assert_eq!(second.imported.len(), 0);
        assert_eq!(second.skipped_existing, 3);

        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod v060_feature_tests {
    use crate::chapters::{compute_chapter_timestamps, ChapterConfig};
    use crate::config::{AppConfig, OutputPreset, TransitionGroup, TransitionPreset};
    use crate::ffmpeg::{EncoderKind, Tools, VideoInfo};
    use crate::pairing::{load_pair_for_video, pair_sidecar_path, save_pair_sidecar};
    use crate::presets::{
        built_in_presets, delete_user_preset, rename_user_preset, save_user_preset, SetupPreset,
    };
    use crate::preview_player::{
        build_video_preview_args_ext, playback_proxy_dimensions, render_transition_preview,
        PreviewFraming, PREVIEW_FPS,
    };
    use crate::shorts::{build_short_filter, FramingMode, ShortJob, ShortSegment};
    use crate::stitch::{
        build_companion_short_filter_ext, run_stitch, ClipSegment, StitchJob, AUDIO_LEVELING_FILTER,
    };
    use crate::updates::{is_newer_version, parse_latest_release_json, parse_semver};
    use crate::youtube::{
        add_one_day_schedule, build_video_metadata_json, parse_local_schedule_against,
        UploadMetadata,
    };
    use crate::youtube_ui::YouTubeUi;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    #[test]
    fn visible_solid_scrollbars_applied_in_theme() {
        let ctx = eframe::egui::Context::default();
        crate::theme::apply_theme(&ctx);
        let scroll = ctx.style().spacing.scroll;
        assert!(!scroll.floating, "scrollbars must not be hidden floating hairlines");
        assert!(scroll.bar_width >= 10.0);
        assert!(scroll.dormant_handle_opacity >= 0.75);
    }

    #[test]
    fn pairing_sidecar_roundtrip_from_main_and_short() {
        let dir = std::env::temp_dir().join(format!("clipfarm_pair_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let main_p = dir.join("highlight_20261228.mp4");
        let short_p = dir.join("highlight_20261228_short.mp4");
        std::fs::write(&main_p, b"main").unwrap();
        std::fs::write(&short_p, b"short").unwrap();

        let sc = save_pair_sidecar(&main_p, &short_p).unwrap();
        assert_eq!(sc, pair_sidecar_path(&main_p));
        assert!(sc.is_file());

        // Lookup from main video
        let from_main = load_pair_for_video(&main_p).expect("pair from main");
        assert_eq!(from_main.main_video, main_p);
        assert_eq!(from_main.companion_short, short_p);

        // Lookup from companion Short
        let from_short = load_pair_for_video(&short_p).expect("pair from short");
        assert_eq!(from_short.main_video, main_p);
        assert_eq!(from_short.companion_short, short_p);

        // Missing file returns None
        let _ = std::fs::remove_file(&short_p);
        assert!(load_pair_for_video(&main_p).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expanded_transitions_backward_compat_groups_and_chapters() {
        assert_eq!(TransitionPreset::ALL.len(), 24);
        // Legacy serde names must still deserialize identically
        for (raw, expected) in [
            ("\"InstantCut\"", TransitionPreset::InstantCut),
            ("\"QuickFade\"", TransitionPreset::QuickFade),
            ("\"FlashWhite\"", TransitionPreset::FlashWhite),
            ("\"ZoomIn\"", TransitionPreset::ZoomIn),
            ("\"WhipLeft\"", TransitionPreset::WhipLeft),
            ("\"WhipRight\"", TransitionPreset::WhipRight),
            ("\"Dissolve\"", TransitionPreset::Dissolve),
        ] {
            let parsed: TransitionPreset = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed, expected);
        }
        // Every TransitionGroup has at least one transition
        for grp in TransitionGroup::ALL {
            assert!(TransitionPreset::ALL.iter().any(|t| t.group() == grp));
        }
        // Non-cut transitions have an xfade filter name and work with chapter timestamp math
        for t in TransitionPreset::ALL {
            if t == TransitionPreset::InstantCut {
                assert!(t.xfade_name().is_none());
            } else {
                assert!(t.xfade_name().is_some());
                let clips = vec![
                    (PathBuf::from("ClipA.mp4"), 15.0),
                    (PathBuf::from("ClipB.mp4"), 15.0),
                ];
                let (entries, total) =
                    compute_chapter_timestamps(&clips, true, 0.5, &ChapterConfig::default());
                assert_eq!(entries.len(), 2);
                assert!((entries[1].start_secs - 14.5).abs() < 0.01);
                assert!((total - 29.5).abs() < 0.01);
            }
        }
    }

    #[test]
    fn preview_proxy_hwaccel_and_transition_preview_render() {
        assert_eq!(PREVIEW_FPS, 24);
        let (pw, ph) = playback_proxy_dimensions(3840, 2160, PreviewFraming::Original);
        assert_eq!((pw, ph), (480, 270));
        let (sw, sh) =
            playback_proxy_dimensions(1920, 1080, PreviewFraming::ShortsCenterCrop { pan: 0.0 });
        assert_eq!((sw, sh), (270, 480));

        let hw_args = build_video_preview_args_ext(
            Path::new("clip.mp4"),
            2.5,
            480,
            270,
            24,
            PreviewFraming::Original,
            1920,
            1080,
            false,
            true,
        );
        assert!(hw_args.windows(2).any(|w| w == ["-hwaccel", "auto"]));
        assert!(hw_args.windows(2).any(|w| w == ["-flags", "low_delay"]));

        let tools = Tools::discover(None, None, None);
        if let Some(ff) = tools.ffmpeg {
            let out = render_transition_preview(&ff, TransitionPreset::Radial, 0.4, None, None)
                .expect("transition preview should render");
            assert!(out.is_file());
            assert!(std::fs::metadata(&out).unwrap().len() > 500);
            let _ = std::fs::remove_file(out);
        }
    }

    #[test]
    fn audio_leveling_and_separate_game_music_volumes() {
        // Companion Short filter with audio leveling ON & custom volumes
        let specs = vec![(1920, 1080, true, 10.0), (1920, 1080, true, 10.0)];
        let (fc_on, _, fa_on, _) = build_companion_short_filter_ext(
            &specs,
            30,
            TransitionPreset::QuickFade,
            0.4,
            true,
            0.75,
            Some(2),
            0.40,
            true,
        );
        assert!(fc_on.contains("volume=0.75"));
        assert!(fc_on.contains("volume=0.40"));
        assert!(fc_on.contains(AUDIO_LEVELING_FILTER));
        assert_eq!(fa_on.as_deref(), Some("[saout]"));

        // Companion Short filter with audio leveling OFF
        let (fc_off, _, fa_off, _) = build_companion_short_filter_ext(
            &specs,
            30,
            TransitionPreset::InstantCut,
            0.4,
            true,
            1.0,
            Some(2),
            0.35,
            false,
        );
        assert!(!fc_off.contains("loudnorm="));
        assert_eq!(fa_off.as_deref(), Some("[saout]"));

        // Shorts Remix filter with audio leveling ON
        let sjob = ShortJob {
            ffmpeg: PathBuf::from("ffmpeg"),
            source: PathBuf::from("in.mp4"),
            info: VideoInfo {
                duration: 30.0,
                width: 1920,
                height: 1080,
                fps: 30.0,
                has_audio: true,
            },
            segments: vec![ShortSegment { start: 0.0, end: 10.0 }],
            output_dir: std::env::temp_dir(),
            framing: FramingMode::CenterCrop,
            pan: 0.0,
            transition: TransitionPreset::InstantCut,
            keep_game_audio: true,
            game_audio_volume: 0.80,
            music_path: None,
            music_volume: 0.35,
            audio_normalize_enabled: true,
            encoder: EncoderKind::Libx264,
        };
        let (sfc, _, sfa, _) = build_short_filter(&sjob);
        assert!(sfc.contains("volume=0.80"));
        assert!(sfc.contains(AUDIO_LEVELING_FILTER));
        assert_eq!(sfa.as_deref(), Some("[aout]"));
    }

    #[test]
    fn scheduled_uploads_validation_plus_one_day_and_metadata_json() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);

        // Past date must be rejected
        assert!(parse_local_schedule_against("2025-01-01", "10:00", now).is_err());
        // Invalid format must be rejected
        assert!(parse_local_schedule_against("not-a-date", "10:00", now).is_err());
        // Future date succeeds and returns RFC3339 UTC ending in Z
        let future = parse_local_schedule_against("2027-06-15", "18:30", now).unwrap();
        assert!(future.ends_with('Z'));

        // +1 day helper
        let (next_d, next_t) = add_one_day_schedule("2026-12-31", "15:45").unwrap();
        assert_eq!(next_d, "2027-01-01");
        assert_eq!(next_t, "15:45");

        // Scheduled upload forces privacyStatus = "private" and emits status.publishAt
        let meta = UploadMetadata {
            title: "Scheduled Test".to_string(),
            description: "Desc".to_string(),
            tags_csv: "gaming, highlights".to_string(),
            category_id: "20".to_string(),
            privacy_status: "public".to_string(),
            is_short: false,
            music_credit: String::new(),
            publish_at: Some(future.clone()),
        };
        let body = build_video_metadata_json(&meta);
        assert_eq!(body["status"]["privacyStatus"], "private");
        assert_eq!(body["status"]["publishAt"], future);
    }

    #[test]
    fn saved_presets_crud_built_ins_and_no_credentials() {
        let builtins = built_in_presets();
        assert!(builtins.iter().any(|p| p.name == "4K Compilation"));
        assert!(builtins.iter().any(|p| p.name == "Beat-Synced Montage"));

        let mut cfg = AppConfig::default();
        cfg.youtube_client_id = "secret-client-id".to_string();
        cfg.youtube_client_secret = "secret-client-secret".to_string();
        cfg.youtube_refresh_token = "secret-refresh-token".to_string();
        cfg.output_preset = OutputPreset::YouTube4K;
        cfg.transition = TransitionPreset::Radial;
        cfg.game_audio_volume = 0.85;
        cfg.music_volume = 0.45;
        cfg.audio_normalize_enabled = true;

        let mut list: Vec<SetupPreset> = Vec::new();
        save_user_preset(&mut list, "My Arena Setup", &cfg).unwrap();
        assert_eq!(list.len(), 1);

        // Serialized preset JSON must never contain credentials
        let json = serde_json::to_string(&list[0]).unwrap();
        assert!(!json.contains("secret-client-id"));
        assert!(!json.contains("secret-client-secret"));
        assert!(!json.contains("secret-refresh-token"));

        // Cannot overwrite built-in preset
        assert!(save_user_preset(&mut list, "4K Compilation", &cfg).is_err());

        // Rename & apply
        rename_user_preset(&mut list, "My Arena Setup", "Arena 4K").unwrap();
        assert_eq!(list[0].name, "Arena 4K");

        let mut target = AppConfig::default();
        target.youtube_refresh_token = "keep-my-token".to_string();
        list[0].apply_to_config(&mut target);
        assert_eq!(target.output_preset, OutputPreset::YouTube4K);
        assert_eq!(target.transition, TransitionPreset::Radial);
        assert_eq!(target.youtube_refresh_token, "keep-my-token");

        // Delete
        assert!(delete_user_preset(&mut list, "Arena 4K"));
        assert!(list.is_empty());
    }

    #[test]
    fn cancel_render_aborts_cleanly_without_archiving_clips() {
        let tools = Tools::discover(None, None, None);
        let (Some(ff), Some(fp)) = (tools.ffmpeg, tools.ffprobe) else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("clipfarm_cancel_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out_dir = dir.join("_compiled");
        let arch_dir = dir.join("_used");
        std::fs::create_dir_all(&dir).unwrap();

        let clip = dir.join("clip1.mp4");
        let status = crate::ffmpeg::cmd_no_window(&ff)
            .args([
                "-y", "-f", "lavfi", "-i", "color=c=blue:s=320x180:d=1",
                "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-t", "1",
                "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
            ])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(status.success());

        let cancel = Arc::new(AtomicBool::new(true));
        let job = StitchJob {
            ffmpeg: ff,
            ffprobe: fp,
            segments: vec![ClipSegment {
                path: clip.clone(),
                trim_start: 0.0,
                trim_end: 1.0,
            }],
            clips_root: dir.clone(),
            output_dir: out_dir.clone(),
            archive_dir: arch_dir.clone(),
            output_preset: OutputPreset::Original,
            crop_ultrawide_16_9: false,
            encoder: EncoderKind::Libx264,
            transition: TransitionPreset::InstantCut,
            transition_dur: 0.4,
            outro_secs: 0,
            mute_game_audio: false,
            music_path: None,
            move_to_archive: true,
            output_label: "cancelled_test".to_string(),
            render_companion_short: false,
            companion_short_max_secs: 60,
            companion_short_ai: None,
            kill_montage: None,
            chapter_config: Default::default(),
            game_audio_volume: 1.0,
            music_volume: 0.35,
            audio_normalize_enabled: true,
            cancel: Some(cancel),
        };

        let res = run_stitch(&job, |_, _| {});
        assert!(res.is_err());
        assert!(res.unwrap_err().to_lowercase().contains("cancel"));
        // Clip must STILL be in source folder (not archived)
        assert!(clip.is_file());
        assert!(!arch_dir.join("clip1.mp4").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_notice_semver_and_github_json_parsing() {
        assert_eq!(parse_semver("v0.6.0"), Some((0, 6, 0)));
        assert_eq!(parse_semver("0.6.1"), Some((0, 6, 1)));
        assert!(is_newer_version("0.6.0", "v0.6.1"));
        assert!(is_newer_version("0.6.0", "v1.0.0"));
        assert!(!is_newer_version("0.6.0", "v0.6.0"));
        assert!(!is_newer_version("0.6.0", "v0.5.0"));

        let newer_json = r#"{
            "tag_name": "v0.6.1",
            "name": "ClipFarm v0.6.1",
            "html_url": "https://github.com/Duceowen/ClipFarm/releases/tag/v0.6.1",
            "draft": false,
            "prerelease": false
        }"#;
        let info = parse_latest_release_json(newer_json, "0.6.0").expect("should detect update");
        assert_eq!(info.latest_tag, "v0.6.1");
        assert!(info.release_url.contains("v0.6.1"));

        let draft_json = r#"{
            "tag_name": "v0.7.0",
            "html_url": "https://github.com/Duceowen/ClipFarm/releases/tag/v0.7.0",
            "draft": true,
            "prerelease": false
        }"#;
        assert!(parse_latest_release_json(draft_json, "0.6.0").is_none());
    }

    #[test]
    fn connected_metadata_sync_carries_over_unedited_fields() {
        let mut yt = YouTubeUi::new();
        yt.sync_from_thumbnail_maker(
            Some("Epic Highlight Reel"),
            Some("gaming, highlights, montage"),
            Some("Watch till the end!"),
        );
        assert_eq!(yt.current_title(), "Epic Highlight Reel");
        assert_eq!(yt.current_tags(), "gaming, highlights, montage");
        assert_eq!(yt.current_description(), "Watch till the end!");
    }
}
