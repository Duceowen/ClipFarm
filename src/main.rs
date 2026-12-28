#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod chapters;
mod config;
mod ffmpeg;
mod library;
mod music;
mod music_ui;
mod ollama;
mod pairing;
mod presets;
mod preview_player;
mod selftest;
mod shorts;
mod shorts_ui;
mod stitch;
mod tests;
mod theme;
mod thumbnail;
mod updates;
mod youtube;
mod youtube_ui;

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let bt = std::backtrace::Backtrace::force_capture();
        let entry = format!("[{ts}] PANIC at {loc}: {payload}\n{bt}\n---\n");
        eprintln!("{entry}");
        let log_path = config::config_file_path()
            .parent()
            .map(|p| p.join("clipfarm_crash.log"))
            .unwrap_or_else(|| std::path::PathBuf::from("clipfarm_crash.log"));
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write;
            let _ = f.write_all(entry.as_bytes());
        }
    }));
}

fn main() -> eframe::Result<()> {
    install_panic_hook();
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-test-ai") {
        let code = selftest::run_self_test_ai();
        std::process::exit(code);
    }
    if args.iter().any(|a| a == "--self-test-shorts") {
        let code = selftest::run_self_test_shorts();
        std::process::exit(code);
    }
    if args.iter().any(|a| a == "--self-test") {
        let code = selftest::run_self_test();
        std::process::exit(code);
    }

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("ClipFarm Studio — Video Stitcher, Shorts Remix & Music Library")
        .with_inner_size([1280.0, 840.0])
        .with_min_inner_size([960.0, 640.0]);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "ClipFarm",
        options,
        Box::new(|cc| Ok(Box::new(app::ClipFarmApp::new(cc)))),
    )
}

fn load_app_icon() -> Option<eframe::egui::IconData> {
    let bytes = include_bytes!("../assets/clipfarm.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(eframe::egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}
