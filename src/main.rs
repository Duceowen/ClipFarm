#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod config;
mod ffmpeg;
mod library;
mod music;
mod ollama;
mod music_ui;
mod selftest;
mod stitch;
mod thumbnail;
mod tests;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-test-ai") {
        let code = selftest::run_self_test_ai();
        std::process::exit(code);
    }
    if args.iter().any(|a| a == "--self-test") {
        let code = selftest::run_self_test();
        std::process::exit(code);
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("ClipFarm — Clip Stitcher & Thumbnail Maker")
            .with_inner_size([1240.0, 820.0])
            .with_min_inner_size([960.0, 640.0]),
        ..Default::default()
    };

    eframe::run_native(
        "ClipFarm",
        options,
        Box::new(|cc| Ok(Box::new(app::ClipFarmApp::new(cc)))),
    )
}
