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
            outro_secs: 2,
            mute_game_audio: false,
            music_path: None,
            move_to_archive: false,
            output_label: "unit_stitch".to_string(),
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
        assert!(!p.contains("likely Elite Dangerous"), "no hardcoded game");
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
