// codemap — pure Rust, single file, no browser. egui/wgpu UI over the same
// analysis engine (files -> links -> tests) as the web build.

mod analyze;
mod app;
mod data;
mod scan;
pub(crate) use eframe::egui;

fn main() -> eframe::Result {
    let target = std::env::args().nth(1).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 860.0])
            .with_title("codemap"),
        ..Default::default()
    };
    eframe::run_native("codemap", options, Box::new(move |cc| {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        Ok(Box::new(app::CodemapApp::new(target)))
    }))
}
