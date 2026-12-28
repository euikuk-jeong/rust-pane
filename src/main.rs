// Hide the console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use rust_pane::{app, config};

fn main() -> eframe::Result {
    let path = config::default_path();
    let startup = match &path {
        Some(p) => config::load_at_startup(p),
        None => config::Startup {
            settings: config::Settings::default(),
            unknown_keys: Vec::new(),
            invalid_keys: Vec::new(),
            moved_broken_to: None,
            warning: Some("설정 폴더를 찾을 수 없어 설정을 저장하지 않습니다".into()),
        },
    };

    let geometry = startup.settings.window.unwrap_or_default();
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title(app::window_title())
        .with_inner_size([geometry.width, geometry.height])
        .with_min_inner_size([800.0, 500.0])
        // macOS: the app does it, once the window is at its place
        // (`RustPaneApp::new`).
        .with_maximized(geometry.maximized && !cfg!(target_os = "macos"));
    if let (Some(x), Some(y)) = (geometry.x, geometry.y) {
        viewport = viewport.with_position([x, y]);
    }
    // Window and taskbar icon while running (the .exe and the macOS bundle
    // carry their own: build.rs, packaging/macos).
    if let Ok(icon) =
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/icon-256.png"))
    {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "rust-pane",
        options,
        Box::new(|cc| Ok(Box::new(app::RustPaneApp::new(cc, startup, path)))),
    )
}
