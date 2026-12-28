//! OpenMicro desktop app — scaffold window (UI implementation in progress).

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([1024.0, 640.0])
            .with_title("OpenMicro"),
        ..Default::default()
    };
    eframe::run_native(
        "OpenMicro",
        options,
        Box::new(|_cc| Ok(Box::new(ScaffoldApp::default()))),
    )
}

#[derive(Default)]
struct ScaffoldApp;

impl eframe::App for ScaffoldApp {
    fn update(&mut self, ctx: &eframe::egui::Context, _frame: &mut eframe::Frame) {
        eframe::egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("OpenMicro");
            ui.label("Scaffold window — camera pipeline and UI are under construction.");
        });
    }
}
