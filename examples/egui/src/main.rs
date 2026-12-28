//! winstage in an egui app that eframe draws with glow (OpenGL). `probe.rs` has
//! all of it, and nothing of it is left without the feature.
//!
//! cargo build --manifest-path examples\egui\Cargo.toml --features winstage --target-dir target\egui
//! cargo run -- run --flicker click:add type:hello picture:hello -- target\egui\debug\egui-example.exe
//!
//! With wgpu, eframe's default, only pictures are possible: see docs/adopting.md.

use eframe::egui;

#[cfg(feature = "winstage")]
mod probe;

#[derive(Default)]
struct App {
    note: String,
    count: u32,
}

fn main() -> eframe::Result {
    let start = |cc: &eframe::CreationContext<'_>| {
        #[cfg(feature = "winstage")]
        probe::start(cc);
        #[cfg(not(feature = "winstage"))]
        let _ = cc;
        Ok(Box::<App>::default() as Box<dyn eframe::App>)
    };
    let result = eframe::run_native("egui example", Default::default(), Box::new(start));
    #[cfg(feature = "winstage")]
    probe::finish();
    result
}

impl eframe::App for App {
    #[cfg(feature = "winstage")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        probe::add_input(ctx, input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            let add = ui.button("Add");
            let note = ui.text_edit_singleline(&mut self.note);
            if add.clicked() {
                self.count += 1;
                note.request_focus();
            }
            ui.label(format!("{} added, note: {}", self.count, self.note));
            #[cfg(feature = "winstage")]
            probe::frame(
                ui.ctx(),
                vec![
                    probe::control("add", "button", &add, self.count),
                    probe::control("note", "textbox", &note, self.note.as_str()),
                ],
            );
        });
    }
}
