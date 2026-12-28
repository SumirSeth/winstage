//! Steps in awkward apps. This executable is both the test and the app, and the
//! app only ever starts on a hidden desktop.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() -> winstage::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--app") => app::main(&args[1]),
        _ => tests::main(),
    }
}

/// A window with a native text box, and a menu that a click opens.
#[cfg(windows)]
mod app {
    use std::{
        cell::{Cell, OnceCell, RefCell},
        time::Duration,
    };

    use windows::{
        Win32::{
            Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
            UI::Input::KeyboardAndMouse::*, UI::WindowsAndMessaging::*,
        },
        core::w,
    };
    use winstage::{Action, Control, Driver, Frame, Placement, Probe, Rect, Result};

    thread_local! {
        static PROBE: OnceCell<Probe> = const { OnceCell::new() };
        static BUSY: Cell<bool> = const { Cell::new(false) };
        static HOOKED: Cell<bool> = const { Cell::new(true) };
        static KEYS: Cell<u32> = const { Cell::new(0) };
        static SLOW: Cell<bool> = const { Cell::new(false) };
        static MENU: Cell<&str> = const { Cell::new("") };
        /// What is in a text box that the window draws itself.
        static DRAWN: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub fn main(kind: &str) -> Result<()> {
        winstage::hidden_desktop::require_probe_desktop()?;
        BUSY.set(kind == "busy");
        HOOKED.set(kind != "unhooked");
        SLOW.set(kind == "slow");
        DRAWN.set((kind == "drawn").then(|| "old text".into()));
        let probe = Probe::from_env()?.unwrap();
        PROBE.with(|cell| cell.set(probe).ok().unwrap());
        let app = unsafe {
            let instance = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: w!("steps"),
                ..Default::default()
            });
            #[rustfmt::skip]
            let hwnd = CreateWindowExW(Default::default(), w!("steps"), None, WS_POPUP | WS_CLIPCHILDREN,
                50, 60, 200, 100, None, None, Some(instance), None)?;
            #[rustfmt::skip]
            let edit = CreateWindowExW(Default::default(), w!("EDIT"), None, WS_CHILD | WS_VISIBLE,
                10, 10, 100, 20, Some(hwnd), None, Some(instance), None)?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetFocus(Some(edit))?;
            App { hwnd, edit }
        };
        PROBE.with(|probe| probe.get().unwrap().start(app))?;
        let mut message = MSG::default();
        unsafe {
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                // The window never sees it, as with an app's shortcuts.
                if message.message == WM_KEYDOWN && message.wParam.0 == usize::from(VK_ESCAPE.0) {
                    KEYS.set(KEYS.get() + 1);
                    continue;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        PROBE.with(|probe| probe.get().unwrap().finish())
    }

    unsafe extern "system" fn window_proc(h: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match message {
            WM_PAINT => (),
            // Two slow ones, and what the click is for comes last.
            WM_LBUTTONDOWN | WM_MOUSEMOVE if SLOW.get() => {
                std::thread::sleep(Duration::from_millis(150));
                return LRESULT(0);
            }
            WM_LBUTTONUP if SLOW.get() => {
                KEYS.set(KEYS.get() + 1);
                return LRESULT(0);
            }
            WM_LBUTTONUP if DRAWN.with_borrow(Option::is_some) => return LRESULT(0),
            WM_CHAR if DRAWN.with_borrow(Option::is_some) => {
                DRAWN.with_borrow_mut(|text| {
                    let text = text.as_mut().unwrap();
                    match char::from_u32(w.0 as u32).unwrap() {
                        '\u{8}' => drop(text.pop()),
                        letter => text.push(letter),
                    }
                });
                return LRESULT(0);
            }
            // Returns when the menu has closed.
            WM_LBUTTONUP => {
                MENU.set("open ");
                unsafe {
                    let menu = CreatePopupMenu().unwrap();
                    AppendMenuW(menu, MF_STRING, 1, w!("One")).unwrap();
                    let _ = TrackPopupMenu(menu, TPM_RETURNCMD, 60, 70, None, h, None);
                    DestroyMenu(menu).unwrap();
                }
                MENU.set("closed ");
                return LRESULT(0);
            }
            _ => return unsafe { DefWindowProcW(h, message, w, l) },
        }
        if HOOKED.get() {
            let frame = Frame::from_bgra(1, 1, [96.0; 2], vec![1, 2, 3, 255]).unwrap();
            PROBE.with(|probe| {
                probe
                    .get()
                    .unwrap()
                    .frame(frame, Placement::of(h.0).unwrap())
            });
        }
        if BUSY.get() {
            // Slow, and dirty again at once.
            std::thread::sleep(Duration::from_millis(20));
        } else {
            let _ = unsafe { ValidateRect(Some(h), None) };
        }
        LRESULT(0)
    }

    struct App {
        hwnd: HWND,
        edit: HWND,
    }

    /// The steps are over.
    impl Drop for App {
        fn drop(&mut self) {
            unsafe { PostQuitMessage(0) };
        }
    }

    impl Driver for App {
        fn controls(&self) -> Vec<Control> {
            if let Some(text) = DRAWN.with_borrow(Clone::clone) {
                let state = winstage::json!({ "value": text });
                let place = Rect::new(10, 50, 100, 20);
                return vec![Control::new("text", "textbox", "Text", place).state(state)];
            }
            let mut text = [0; 64];
            let length = unsafe { GetWindowTextW(self.edit, &mut text) } as usize;
            let text = String::from_utf16_lossy(&text[..length]);
            let state = format!("{}{} {text}", MENU.get(), KEYS.get());
            vec![Control::new("text", "textbox", "Text", Rect::new(10, 10, 100, 20)).state(state)]
        }

        fn perform(&self, action: &Action) -> Result<()> {
            if *action == Action::Key("Panic".into()) {
                panic!("the driver gave up");
            }
            winstage::send(self.hwnd.0, action, &self.controls())
        }

        fn paint(&self) {
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
    }
}

#[cfg(windows)]
mod tests {
    use std::{
        fs,
        panic::{catch_unwind, resume_unwind},
        path::Path,
        process::Command,
    };

    use serde_json::Value;
    use winstage::Result;

    pub fn main() -> Result<()> {
        let root = std::env::temp_dir().join(format!("winstage steps {}", std::process::id()));
        fs::create_dir(&root)?;
        // Alone, because it measures time.
        let mut result = catch_unwind(|| busy_app(&root));
        for case in [
            text_and_keys,
            replaced_text,
            unhooked,
            panic,
            a_menu,
            slow_handlers,
        ] {
            result = result.and(catch_unwind(|| case(&root)));
        }
        fs::remove_dir_all(&root)?;
        result.unwrap_or_else(|panic| resume_unwind(panic));
        println!("steps in awkward apps passed");
        Ok(())
    }

    /// Waiting for an empty queue would never end, and a picture would wait two
    /// seconds for a frame and fail. How long a step takes is up to the machine,
    /// but a wait is never shorter than asked.
    fn busy_app(root: &Path) {
        let report = run(
            root,
            "busy",
            &["wait:300", "key:Tab", "picture:a", "wait:0"],
        );
        for step in 0..4 {
            assert_eq!(report["steps"][step]["ok"], true, "{report:#}");
        }
        let time = report["steps"][0]["ms"].as_f64().unwrap();
        assert!(time >= 300.0, "{time}");
    }

    /// The state after each step. A step says only what changed.
    fn states(report: &Value) -> Vec<&str> {
        let mut state = "0 ";
        let steps = report["steps"].as_array().unwrap().iter();
        steps
            .map(|step| {
                state = step["changed"][0]["state"].as_str().unwrap_or(state);
                state
            })
            .collect()
    }

    fn text_and_keys(root: &Path) {
        let steps = [
            "type:a ü",
            "key:Backspace",
            "key:B",
            "key:Escape",
            "picture:b",
            "key:Nope",
            "wait:1",
        ];
        let report = run(root, "text", &steps);
        // The app's own loop counts Escape.
        assert_eq!(
            states(&report),
            ["0 a ü", "0 a ", "0 a b", "1 a b", "1 a b", "1 a b"]
        );
        let done = report["steps"].as_array().unwrap();
        let names: Vec<_> = done
            .iter()
            .map(|step| step["step"].as_str().unwrap())
            .collect();
        assert_eq!(names, steps[..6]);
        assert!(Path::new(done[4]["picture"].as_str().unwrap()).ends_with("pictures/b.png"));
        assert_eq!(done[5]["ok"], false);
        let error = done[5]["error"].as_str().unwrap();
        assert!(
            error.contains("unknown key \"Nope\"") && error.contains("PageUp"),
            "{error}"
        );
    }

    /// In a native text box, and in one that the app draws.
    fn replaced_text(root: &Path) {
        let steps = ["type:a", "set:text=b=ü", "type:c", "set:text="];
        let report = run(root, "replaced", &steps);
        assert_eq!(states(&report), ["0 a", "0 b=ü", "0 b=üc", "0 "]);
        let report = run(root, "drawn", &["set:text=b=ü", "set:text="]);
        assert_eq!(report["ok"], true, "{report:#}");
        let value = |step: usize| &report["steps"][step]["changed"][0]["state"]["value"];
        assert_eq!((value(0), value(1)), (&"b=ü".into(), &"".into()));
    }

    fn unhooked(root: &Path) {
        let report = run(root, "unhooked", &["picture:a"]);
        let error = report["steps"][0]["error"].as_str().unwrap();
        for cause in ["a Probe hook where the app draws", "Driver::paint"] {
            assert!(error.contains(cause), "{error}");
        }
    }

    fn panic(root: &Path) {
        let report = run(root, "panic", &["wait:1", "key:Panic", "wait:1"]);
        assert!(
            report["exit_code"].as_u64().is_some_and(|code| code != 0),
            "{report:#}"
        );
        let steps = report["steps"].as_array().unwrap();
        assert_eq!((steps.len(), &steps[0]["ok"]), (2, &true.into()));
        assert_eq!(steps[1]["error"], "driver panicked: the driver gave up");
    }

    /// The click's handler returns only when the menu closes.
    fn a_menu(root: &Path) {
        let steps = ["click:text", "wait:50", "key:Escape", "type:x"];
        let report = run(root, "menu", &steps);
        assert_eq!(
            states(&report),
            ["open 0 ", "open 0 ", "closed 0 ", "closed 0 x"]
        );
        assert_eq!(report["ok"], true, "{report:#}");
    }

    /// The step is not over before the last of its messages is handled.
    fn slow_handlers(root: &Path) {
        let report = run(root, "slow", &["click:text", "click:text"]);
        assert_eq!(states(&report), ["1 ", "2 "]);
    }

    fn run(root: &Path, kind: &str, steps: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_winstage"))
            .args(["run", "--json", "--timeout", "30", "--out"])
            .arg(root.join(kind))
            .args(steps)
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--app", kind])
            .output()
            .unwrap();
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)))
    }
}
