//! The smallest app with winstage in it: one button that counts clicks.
//! The lines marked "winstage" are what it adds. docs/adopting.md explains them.
//!
//! cargo build --example minimal
//! cargo run -- open target\debug\examples\minimal.exe
//! cargo run -- do click:count
//! cargo run -- close

use std::cell::{Cell, OnceCell};

use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Gdi::ValidateRect,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::*,
};
use winstage::{Action, Control, Driver, Probe, Rect}; // winstage

const BUTTON: Rect = Rect::new(20, 20, 160, 40);

thread_local! {
    static CLICKS: Cell<u32> = const { Cell::new(0) };
    static TARGET: OnceCell<ID2D1HwndRenderTarget> = const { OnceCell::new() };
    static PROBE: OnceCell<Probe> = const { OnceCell::new() }; // winstage
}

fn main() -> winstage::Result<()> {
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: w!("minimal"),
            ..Default::default()
        };
        RegisterClassW(&class);
        #[rustfmt::skip]
        let hwnd = CreateWindowExW(Default::default(), w!("minimal"), w!("Minimal"), WS_POPUP,
            100, 100, 200, 80, None, None, Some(instance), None)?;
        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let properties = D2D1_RENDER_TARGET_PROPERTIES {
            usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE, // winstage
            ..Default::default()
        };
        let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: 200,
                height: 80,
            },
            ..Default::default()
        };
        let target = factory.CreateHwndRenderTarget(&properties, &window)?;
        let _ = TARGET.with(|cell| cell.set(target));

        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        // winstage: only when started by the winstage command
        if let Some(probe) = Probe::from_env()? {
            probe.start(Buttons(hwnd))?;
            let _ = PROBE.with(|cell| cell.set(probe));
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    PROBE.with(|probe| probe.get().map(Probe::finish)); // winstage
    Ok(())
}

fn draw(hwnd: HWND, target: &ID2D1HwndRenderTarget) {
    let blue = D2D1_COLOR_F {
        b: 1.0,
        a: 1.0,
        ..Default::default()
    };
    // Each click makes the button one step wider.
    let button = D2D_RECT_F {
        left: 20.0,
        top: 20.0,
        right: 40.0 + 20.0 * CLICKS.get() as f32,
        bottom: 60.0,
    };
    unsafe {
        target.BeginDraw();
        target.Clear(None);
        if let Ok(brush) = target.CreateSolidColorBrush(&blue, None) {
            target.FillRectangle(&button, &brush);
        }
        PROBE.with(|probe| {
            if let Some(probe) = probe.get() {
                probe.d2d(target.as_raw(), hwnd.0); // winstage
            }
        });
        let _ = target.EndDraw(None, None);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_PAINT => {
            let _ = TARGET.with(|target| target.get().map(|target| draw(hwnd, target)));
            let _ = unsafe { ValidateRect(Some(hwnd), None) };
        }
        WM_LBUTTONUP => {
            CLICKS.set(CLICKS.get() + 1);
            repaint(hwnd);
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, message, w, l) },
    }
    LRESULT(0)
}

fn repaint(hwnd: HWND) {
    let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
}

/// winstage: what can be pressed, how, and how to draw.
struct Buttons(HWND);

impl Driver for Buttons {
    fn controls(&self) -> Vec<Control> {
        vec![Control::new("count", "button", "Count", BUTTON).state(CLICKS.get())]
    }

    fn perform(&self, action: &Action) -> winstage::Result<()> {
        winstage::send(self.0.0, action, &self.controls())
    }

    fn paint(&self) {
        repaint(self.0);
    }
}
