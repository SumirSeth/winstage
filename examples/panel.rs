//! A panel with buttons, a text box and a list. It opens with an animation, has
//! two themes and draws with Direct2D. The tests run it too.
//! Read minimal.rs first.

#[cfg(windows)]
#[path = "panel/scene.rs"]
mod scene;

#[cfg(windows)]
mod app {
    use std::cell::RefCell;
    use windows::{
        Win32::{
            Foundation::*,
            Graphics::Gdi::*,
            System::LibraryLoader::GetModuleHandleW,
            UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
        },
        core::w,
    };
    use winstage::{Action, Control, Driver, Probe, Result};

    use super::scene::{CONTROLS, QUERY, Scene};

    const WM_MOUSELEAVE: u32 = 0x02a3;

    struct Window(HWND);

    impl Window {
        fn new() -> Result<Self> {
            let name = w!("winstage Quick panel");
            unsafe {
                let instance = GetModuleHandleW(None)?.into();
                RegisterClassW(&WNDCLASSW {
                    hInstance: instance,
                    lpszClassName: name,
                    lpfnWndProc: Some(window_proc),
                    hCursor: LoadCursorW(None, IDC_ARROW)?,
                    ..Default::default()
                });
                let title = w!("Quick panel");
                let instance = Some(instance);
                #[rustfmt::skip]
                let window = CreateWindowExW(WS_EX_APPWINDOW, name, title, WS_POPUP,
                    150, 156, 392, 280, None, None, instance, None)?;
                Ok(Self(window))
            }
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            // The scene is gone by now. WM_DESTROY must not look for it.
            let _ = unsafe {
                SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
                DestroyWindow(self.0)
            };
        }
    }

    #[cfg(test)]
    pub fn baseline() -> Result<[winstage::Frame; 3]> {
        assert!(Probe::from_env()?.is_none());
        let window = Window::new()?;
        let mut scene = Scene::new(window.0, None, true)?;
        let flags = SWP_NOACTIVATE | SWP_NOZORDER;
        unsafe {
            SetWindowPos(window.0, None, 150, 120, 440, 388, flags)?;
            let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
        }
        scene.resize(388 << 16 | 440);
        let mut frame = || {
            let mut frame = Err("the panel did not draw".into());
            scene.draw(|target| frame = unsafe { winstage::Frame::from_d2d(target) })?;
            frame
        };
        Ok([frame()?, frame()?, frame()?])
    }

    pub struct Flags {
        pub gdi: bool,
        pub panic_on_key: bool,
    }

    pub fn run(flags: Flags) -> Result<()> {
        let probe = Probe::from_env()?;
        // Declared first, so it is dropped after the window that points to it.
        let scene;
        let window = Window::new()?;
        let hwnd = window.0;
        scene = RefCell::new(Scene::new(hwnd, probe.as_ref(), flags.gdi)?);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &scene as *const _ as isize);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(hwnd);
            SetTimer(Some(hwnd), 1, 15, None);
        }
        let driver = PanelDriver {
            hwnd,
            panic_on_key: flags.panic_on_key,
        };
        if let Some(probe) = &probe {
            probe.start(driver)?;
        }
        let mut message = MSG::default();
        unsafe {
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                // As an app does that has shortcuts: the window never sees F5.
                if message.message == WM_KEYDOWN && message.wParam.0 == usize::from(VK_F5.0) {
                    scene.borrow_mut().activate(0);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    continue;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if let Some(probe) = &probe {
            probe.finish()?;
        }
        Ok(())
    }

    unsafe fn scene<'a>(hwnd: HWND) -> Option<&'a RefCell<Scene<'a>>> {
        // Registered for the lifetime of the message loop and fetched on its UI thread.
        unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Scene>).as_ref() }
    }

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_DESTROY {
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        let Some(scene) = (unsafe { scene(hwnd) }) else {
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        };
        if msg == WM_TIMER {
            let elapsed = scene
                .try_borrow()
                .map(|scene| scene.opened.elapsed())
                .unwrap_or_default();
            let t = (elapsed.as_secs_f32() / 0.24).min(1.0);
            let ease = 1.0 - (1.0 - t).powi(3);
            unsafe {
                // WM_SIZE re-enters the procedure. The scene borrow has ended.
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    150,
                    156 - (36.0 * ease).round() as i32,
                    392 + (48.0 * ease).round() as i32,
                    280 + (108.0 * ease).round() as i32,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                if t == 1.0 {
                    let _ = KillTimer(Some(hwnd), 1);
                }
            }
            return LRESULT(0);
        }
        if msg == WM_PAINT {
            let mut paint = PAINTSTRUCT::default();
            unsafe { BeginPaint(hwnd, &mut paint) };
            if let Ok(mut scene) = scene.try_borrow_mut() {
                let probe = scene.probe;
                let _ = scene.draw(|target| {
                    if let Some(probe) = probe {
                        unsafe { probe.d2d(target, hwnd.0) };
                    }
                });
            }
            let _ = unsafe { EndPaint(hwnd, &paint) };
            return LRESULT(0);
        }
        let Ok(mut scene) = scene.try_borrow_mut() else {
            return LRESULT(0);
        };
        match msg {
            WM_SIZE if l.0 != 0 => scene.resize(l.0 as u32),
            WM_MOUSEMOVE => {
                scene.hover = hit(&scene, l);
                let _ = unsafe {
                    TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    })
                };
            }
            WM_MOUSELEAVE => scene.hover = None,
            WM_LBUTTONDOWN => {
                scene.focus = hit(&scene, l);
                scene.pressed = scene.focus;
            }
            WM_LBUTTONUP => {
                if let Some(index) = scene.pressed.take().filter(|&i| Some(i) == hit(&scene, l)) {
                    scene.activate(index);
                }
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => scene.scroll((w.0 >> 16) as i16),
            WM_CHAR if scene.focus == Some(QUERY) => {
                scene.character(char::from_u32(w.0 as u32).unwrap_or('?'));
            }
            WM_KEYDOWN => match VIRTUAL_KEY(w.0 as u16) {
                VK_RETURN => {
                    if let Some(index) = scene.focus {
                        scene.activate(index);
                    }
                }
                VK_UP => scene.scroll(1),
                VK_DOWN => scene.scroll(-1),
                VK_ESCAPE => {
                    let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
                _ => (),
            },
            _ => {
                drop(scene);
                return unsafe { DefWindowProcW(hwnd, msg, w, l) };
            }
        }
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        LRESULT(0)
    }

    fn hit(scene: &Scene<'_>, point: LPARAM) -> Option<usize> {
        let (x, y) = (point.0 as i16 as i32, (point.0 >> 16) as i16 as i32);
        (0..CONTROLS.len()).find(|&index| {
            let rect = scene.bounds(index);
            (rect.x..rect.x + rect.width as i32).contains(&x)
                && (rect.y..rect.y + rect.height as i32).contains(&y)
        })
    }

    struct PanelDriver {
        hwnd: HWND,
        panic_on_key: bool,
    }

    impl Driver for PanelDriver {
        fn controls(&self) -> Vec<Control> {
            let Some(scene) = (unsafe { scene(self.hwnd) }) else {
                return Vec::new();
            };
            scene.borrow().controls()
        }

        fn perform(&self, action: &Action) -> Result<()> {
            match action {
                Action::Focus(id) => {
                    let scene = unsafe { scene(self.hwnd) }.ok_or("the panel is closed")?;
                    scene.borrow_mut().focus = CONTROLS.iter().position(|(name, ..)| name == id);
                    Ok(())
                }
                Action::Key(name) if name == "Panic" && self.panic_on_key => {
                    panic!("panel driver fixture panic")
                }
                _ => winstage::send(self.hwnd.0, action, &self.controls()),
            }
        }

        fn paint(&self) {
            let _ = unsafe {
                RedrawWindow(Some(self.hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW)
            };
        }
    }
}

#[cfg(all(test, windows))]
pub use app::baseline;

#[cfg(windows)]
pub fn main() -> winstage::Result<()> {
    let has = |flag| std::env::args().any(|arg| arg == flag);
    app::run(app::Flags {
        gdi: !has("--no-gdi"),
        panic_on_key: has("--panic-on-key"),
    })
}

#[cfg(not(windows))]
fn main() {}
