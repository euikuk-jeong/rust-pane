//! UI state and screen composition.
//!
//! Keep file system work out of this module: call into `crate::filesystem`
//! so that logic stays testable without a GUI.

use eframe::egui;

pub struct RustPaneApp {}

impl RustPaneApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        Self {}
    }
}

impl eframe::App for RustPaneApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.centered_and_justified(|ui| {
                ui.heading("rust-pane");
            });
        });
    }
}
