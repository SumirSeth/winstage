use std::{
    cell::{OnceCell, RefCell},
    collections::VecDeque,
    ffi::c_void,
    sync::Arc,
};

use eframe::{egui, egui_glow};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winstage::{Action, Control, Driver, Frame, Placement, Probe, Rect, Result, Value};

thread_local! {
    /// The probe and eframe's window. Empty unless winstage started the app.
    static PROBE: OnceCell<(Probe, *mut c_void)> = const { OnceCell::new() };
    /// The events of the next frame, of the one after it, and so on.
    static INPUT: RefCell<VecDeque<Vec<egui::Event>>> = const { RefCell::new(VecDeque::new()) };
    static CONTROLS: RefCell<Vec<Control>> = const { RefCell::new(Vec::new()) };
}

pub fn start(cc: &eframe::CreationContext<'_>) {
    let Some(probe) = Probe::from_env().expect("winstage") else {
        return;
    };
    let window = cc.window_handle().expect("a window");
    let RawWindowHandle::Win32(window) = window.as_raw() else {
        return;
    };
    // winit owns the message loop, so the steps have to run from it.
    let ui = Ui(cc.egui_ctx.clone());
    probe.start(ui).expect("winstage");
    PROBE.with(|cell| cell.set((probe, window.hwnd.get() as *mut c_void)).ok());
}

pub fn add_input(ctx: &egui::Context, input: &mut egui::RawInput) {
    INPUT.with_borrow_mut(|frames| {
        input
            .events
            .extend(frames.pop_front().into_iter().flatten());
        if !frames.is_empty() {
            ctx.request_repaint();
        }
    });
}

pub fn control(
    id: &str,
    role: &str,
    response: &egui::Response,
    state: impl Into<Value>,
) -> Control {
    let area = response.rect * response.ctx.pixels_per_point();
    let (width, height) = (area.width() as u32, area.height() as u32);
    let area = Rect::new(area.left() as i32, area.top() as i32, width, height);
    Control::new(id, role, id, area).state(state)
}

/// After the message loop.
pub fn finish() {
    PROBE.with(|probe| probe.get().map(|(probe, _)| probe.finish()));
}

/// Call at the end of every frame.
pub fn frame(ctx: &egui::Context, controls: Vec<Control>) {
    CONTROLS.set(controls);
    if !PROBE.with(|probe| probe.get().is_some_and(|(probe, _)| probe.wants_frame())) {
        return;
    }
    // Runs while egui paints this frame, after everything on the layers below.
    // egui's own screenshot command would come one frame late and make the app
    // draw without end.
    let read = egui_glow::CallbackFn::new(|info, painter| {
        let image = painter.read_screen_rgba(info.screen_size_px);
        let [width, height] = image.resolution().map(|size| size as u32);
        let pixels = image.pixels().iter();
        let bgra = pixels.flat_map(|p| [p.b(), p.g(), p.r(), 255]).collect();
        let dpi = [96.0 * info.pixels_per_point; 2];
        PROBE.with(|probe| {
            let (probe, window) = probe.get().expect("asked above");
            if let (Ok(frame), Ok(place)) = (
                Frame::from_bgra(width, height, dpi, bgra),
                Placement::of(*window),
            ) {
                probe.frame(frame, place);
            }
        });
    });
    let layer = ctx.layer_painter(egui::LayerId::debug());
    layer.add(egui::PaintCallback {
        rect: ctx.content_rect(),
        callback: Arc::new(read),
    });
}

/// egui takes events, not window messages, so `winstage::send` is no use here.
struct Ui(egui::Context);

impl Driver for Ui {
    fn controls(&self) -> Vec<Control> {
        CONTROLS.with_borrow(Clone::clone)
    }

    fn perform(&self, action: &Action) -> Result<()> {
        let modifiers = egui::Modifiers::NONE;
        let key = |key, modifiers| {
            [true, false].map(|pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            })
        };
        let events = match action {
            Action::Set { id, text } => {
                self.perform(&Action::Click(id.clone()))?;
                // The box has the focus in the frame after the click.
                let mut events = key(egui::Key::A, egui::Modifiers::COMMAND).to_vec();
                match text.as_str() {
                    "" => events.extend(key(egui::Key::Backspace, modifiers)),
                    text => events.push(egui::Event::Text(text.into())),
                }
                events
            }
            Action::Click(id) | Action::DoubleClick(id) | Action::Hover(id) => {
                let controls = self.controls();
                let control = controls.iter().find(|control| control.id == *id);
                let b = control.ok_or("the control is gone")?.bounds;
                let middle = egui::pos2(
                    b.x as f32 + b.width as f32 / 2.0,
                    b.y as f32 + b.height as f32 / 2.0,
                );
                let pos = middle / self.0.pixels_per_point();
                let button = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                };
                let mut events = vec![egui::Event::PointerMoved(pos)];
                let clicks = match action {
                    Action::Click(_) => 1,
                    Action::DoubleClick(_) => 2,
                    _ => 0,
                };
                for _ in 0..clicks {
                    events.extend([button(true), button(false)]);
                }
                events
            }
            Action::Type(text) => vec![egui::Event::Text(text.clone())],
            Action::Key(name) => {
                let named = egui::Key::from_name(name);
                let named = named.ok_or_else(|| format!("egui has no key {name:?}"))?;
                key(named, modifiers).to_vec()
            }
            _ => return Err(format!("this example cannot do {action}").into()),
        };
        INPUT.with_borrow_mut(|input| input.push_back(events));
        self.0.request_repaint();
        Ok(())
    }

    fn paint(&self) {
        self.0.request_repaint();
    }
}
