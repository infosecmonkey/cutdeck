// No console window behind the app on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

use cutdeck::app::App;
use eframe::egui;

struct Window(App);

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.show(ui);
    }
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.0.prefs);
    }
    fn on_exit(&mut self) {
        self.0.shut_down();
    }
}

fn main() -> ExitCode {
    // Files can be given on the command line or by "Open with" on Windows and Linux.
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_file()).collect();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("CutDeck")
        .with_app_id("cutdeck")
        .with_inner_size([1180.0, 800.0])
        .with_min_inner_size([900.0, 600.0])
        .with_drag_and_drop(true);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-512.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let run = eframe::run_native(
        "CutDeck",
        options,
        Box::new(|cc| {
            let prefs = cc.storage.and_then(|s| eframe::get_value(s, eframe::APP_KEY)).unwrap_or_default();
            let mut app = App::new(&cc.egui_ctx, prefs);
            app.add_files(files);
            Ok(Box::new(Window(app)))
        }),
    );
    match run {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("CutDeck failed to start: {e}");
            ExitCode::FAILURE
        }
    }
}
