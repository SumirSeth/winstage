//! The app under test. It draws on the CPU, and its window only says that it
//! is open.

use std::{
    cell::{Cell, OnceCell},
    ffi::OsStr,
    io::Write,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        System::{StationsAndDesktops::*, Threading::GetCurrentThreadId},
        UI::{Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
    },
    core::w,
};
use winstage::{
    Action, Control, Driver, Frame, Placement, Probe, Rect, Result, hidden_desktop, json,
};

pub fn main(kind: &str, args: Vec<String>) {
    hidden_desktop::require_probe_desktop().expect("the test app must stay out of sight");
    match kind {
        // Tells the test what to look for once it is gone.
        "sleep" => {
            println!("{} {}", std::process::id(), desktop_name());
            std::thread::sleep(Duration::from_secs(120));
        }
        "name" => println!("{}", desktop_name()),
        "plain" => println!("hello from an app without the probe"),
        "broken" => {
            eprintln!("cannot find settings.toml");
            std::process::exit(3);
        }
        "echo" => {
            for arg in args {
                println!("arg {arg}");
            }
            println!("dir {}", std::env::current_dir().unwrap().display());
            for name in ["GREETING", "WINSTAGE_RECORD", "USERPROFILE"] {
                println!("{name} {:?}", std::env::var(name).ok());
            }
            eprintln!("last");
        }
        "native" => native(),
        "form" => form(),
        "probed" | "told" => {
            if kind == "told" {
                // Tells the test what to look for once it is gone.
                println!("{} {}", std::process::id(), desktop_name());
            } else {
                println!("ready");
            }
            let has = |name: &str| args.iter().any(|arg| arg == name);
            let pipe = std::env::var_os("WINSTAGE_PIPE").unwrap();
            let recording = std::env::var_os("WINSTAGE_RECORD").map(PathBuf::from);
            if has("block") {
                let out = recording.as_deref().unwrap().parent().unwrap();
                std::fs::create_dir(out.join("report.html")).unwrap();
                std::fs::write(out.join("flickers"), "").unwrap();
            }
            let probe = Rc::new(Probe::from_env().unwrap().expect("a probe"));
            if has("parent") {
                child(None);
                child(Some(&pipe));
            }
            if has("opening") {
                // As after a slow start: long at rest, and then it moves.
                std::thread::sleep(Duration::from_millis(100));
                start_animation(&probe);
            }
            run(&probe, has("stay"));
            probe.finish().unwrap();
            if has("spoil") {
                std::fs::write(recording.unwrap(), "no recording").unwrap();
            }
        }
        // Started by an app that has the probe.
        "child" => {
            let told = std::env::var_os("WINSTAGE_PIPE").is_some();
            let takes_part = Probe::from_env().unwrap().is_some();
            println!("child told: {told}, takes part: {takes_part}");
        }
        // Finishes the probe at the end of the thread, which is after Windows
        // has ended all others.
        "careless" => {
            thread_local! {
                static PROBE: OnceCell<Late> = const { OnceCell::new() };
            }
            struct Late(Rc<Probe>);
            impl Drop for Late {
                fn drop(&mut self) {
                    self.0.finish().unwrap();
                }
            }
            let probe = Rc::new(Probe::from_env().unwrap().unwrap());
            PROBE.with(|cell| cell.set(Late(probe.clone())).ok().unwrap());
            run(&probe, false);
            for shade in 0..7 {
                let pixels = vec![shade; 2000 * 2000 * 4];
                let frame = Frame::from_bgra(2000, 2000, [96.0; 2], pixels).unwrap();
                probe.frame(frame, PLACE);
            }
        }
        other => panic!("no kind {other}"),
    }
}

fn desktop_name() -> String {
    let mut name = [0u16; 128];
    unsafe {
        let desktop = GetThreadDesktop(GetCurrentThreadId()).unwrap();
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        )
        .unwrap();
    }
    let end = name.iter().position(|&unit| unit == 0).unwrap();
    String::from_utf16(&name[..end]).unwrap()
}

fn child(pipe: Option<&OsStr>) {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(["--app", "child"]);
    if let Some(pipe) = pipe {
        command.env("WINSTAGE_PIPE", pipe);
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = command.creation_flags(CREATE_NO_WINDOW).status().unwrap();
    assert!(status.success());
}

/// Until the command is done with it, or until it is ended with `stay`.
fn run(probe: &Rc<Probe>, stay: bool) {
    let window = show_window();
    probe
        .start(Screen {
            probe: probe.clone(),
            on: Cell::new(false),
            extra: Cell::new(false),
            wide: Cell::new(false),
            dark: Cell::new(false),
            empty: Cell::new(false),
            stay,
            window,
        })
        .unwrap();
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        unsafe { DispatchMessageW(&message) };
    }
    if message.wParam.0 != 0 {
        std::process::exit(message.wParam.0 as i32);
    }
}

struct Screen {
    probe: Rc<Probe>,
    on: Cell<bool>,
    extra: Cell<bool>,
    /// A button that reaches out of the window.
    wide: Cell<bool>,
    dark: Cell<bool>,
    empty: Cell<bool>,
    stay: bool,
    window: HWND,
}

/// Buttons and a label, made by Windows. Does not use the library.
fn native() {
    unsafe extern "system" fn window_proc(h: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match (message, w.0 & 0xffff) {
            (WM_COMMAND, 1) => unsafe {
                let label = GetDlgItem(Some(h), 3).unwrap();
                SetWindowTextW(label, w!("Pressed")).unwrap();
            },
            (WM_COMMAND, 2) => unsafe { DestroyWindow(h).unwrap() },
            (WM_COMMAND, 4) => unsafe {
                MessageBoxW(Some(h), w!("Really?"), w!("Confirm"), MB_OKCANCEL);
            },
            (WM_COMMAND, 5) => std::thread::sleep(Duration::from_secs(600)),
            (WM_DESTROY, _) => unsafe { PostQuitMessage(0) },
            _ => return unsafe { DefWindowProcW(h, message, w, l) },
        }
        LRESULT(0)
    }
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            lpszClassName: w!("native"),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(6 as _),
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&class), 0);
        #[rustfmt::skip]
        let window = CreateWindowExW(Default::default(), w!("native"), w!("Native"), WS_OVERLAPPEDWINDOW,
            100, 100, 300, 280, None, None, None, None).unwrap();
        for (id, class, text) in [
            (1, w!("BUTTON"), w!("Press me")),
            (2, w!("BUTTON"), w!("Quit")),
            (3, w!("STATIC"), w!("Waiting")),
            (4, w!("BUTTON"), w!("Ask")),
            (5, w!("BUTTON"), w!("Hang")),
        ] {
            #[rustfmt::skip]
            CreateWindowExW(Default::default(), class, text, WS_CHILD | WS_VISIBLE,
                10, id * 40 - 30, 120, 30, Some(window), Some(HMENU(id as usize as _)), None, None).unwrap();
        }
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// Two text boxes in an app with the library, which leaves the steps to `send`.
fn form() {
    struct Form {
        probe: Rc<Probe>,
        window: HWND,
        fields: [(&'static str, HWND); 2],
    }
    impl Driver for Form {
        fn controls(&self) -> Vec<Control> {
            let field = |(index, (id, field)): (usize, &(&str, HWND))| {
                let mut text = [0; 64];
                let length = unsafe { GetWindowTextW(*field, &mut text) } as usize;
                let place = Rect::new(20, 20 + 40 * index as i32, 200, 24);
                Control::new(*id, "edit", *id, place)
                    .state(json!({ "value": String::from_utf16_lossy(&text[..length]) }))
            };
            self.fields.iter().enumerate().map(field).collect()
        }

        fn perform(&self, action: &Action) -> Result<()> {
            match action {
                Action::Focus(id) => {
                    let known = self.fields.iter().find(|(name, _)| name == id);
                    let (_, field) = known.ok_or("no such field")?;
                    unsafe { SetFocus(Some(*field))? };
                    Ok(())
                }
                other => winstage::send(self.window.0, other, &self.controls()),
            }
        }

        fn paint(&self) {
            // Not of one colour, as a window that did not draw would be.
            let pixels = [[240, 240, 240, 255], [60, 60, 60, 255]].concat();
            let pixels = pixels.repeat((SIZE[0] * SIZE[1] / 2) as usize);
            let frame = Frame::from_bgra(SIZE[0], SIZE[1], [96.0; 2], pixels).unwrap();
            self.probe.frame(frame, PLACE);
        }
    }
    unsafe {
        let window = show_window();
        let field = |y: i32| {
            #[rustfmt::skip]
            let field = CreateWindowExW(Default::default(), w!("EDIT"), w!(""), WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                20, y, 200, 24, Some(window), None, None, None);
            field.unwrap()
        };
        let probe = Rc::new(Probe::from_env().unwrap().expect("a probe"));
        let fields = [("first", field(20)), ("last", field(60))];
        let form = Form {
            probe: probe.clone(),
            window,
            fields,
        };
        probe.start(form).unwrap();
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if !IsDialogMessageW(window, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

/// It has the class of a label, so it needs no code of its own.
fn show_window() -> HWND {
    unsafe {
        #[rustfmt::skip]
        let window = CreateWindowExW(Default::default(), w!("STATIC"), w!("Test app"), WS_POPUP,
            100, 100, 320, 200, None, None, None, None).unwrap();
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        window
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if self.stay {
            // After the recording is closed, so it cannot have them.
            (0..3).for_each(|_| self.draw(false));
        } else {
            unsafe { PostQuitMessage(0) };
        }
    }
}

const SIZE: [u32; 2] = [320, 200];
const PLACE: Placement = Placement {
    window: 7,
    x: -40,
    y: 100,
    visible: true,
};

impl Screen {
    fn draw(&self, flash: bool) {
        let [width, height] = self.size();
        let ground = if self.dark.get() {
            [0x20, 0x20, 0x20, 255]
        } else {
            [0xf4, 0xf2, 0xf0, 255]
        };
        let mut pixels = ground.repeat((width * height) as usize);
        let mut fill = |rect: Rect, color: [u8; 4]| {
            for y in rect.y as u32..rect.y as u32 + rect.height {
                for x in rect.x as u32..rect.x as u32 + rect.width {
                    if x >= width || y >= height {
                        continue;
                    }
                    let at = ((y * width + x) * 4) as usize;
                    pixels[at..at + 4].copy_from_slice(&color);
                }
            }
        };
        let color = if self.on.get() {
            [0x3c, 0x9a, 0x2e, 255]
        } else {
            [0xc8, 0x6a, 0x2c, 255]
        };
        fill(Rect::new(20, 20, 120, 40), color);
        if flash {
            fill(Rect::new(180, 120, 60, 30), [0, 0, 0, 255]);
        }
        if self.empty.get() {
            pixels.fill(255);
        }
        let frame = Frame::from_bgra(width, height, [96.0; 2], pixels).unwrap();
        self.probe.frame(frame, PLACE);
    }

    /// Of the window, which the resize step changes.
    fn size(&self) -> [u32; 2] {
        let mut area = Default::default();
        unsafe { GetClientRect(self.window, &mut area).unwrap() };
        [area.right, area.bottom].map(|side| side.max(1) as u32)
    }
}

thread_local! {
    static ANIMATION: Cell<Option<(Rc<Probe>, u8)>> = const { Cell::new(None) };
}

fn start_animation(probe: &Rc<Probe>) {
    ANIMATION.set(Some((probe.clone(), 0)));
    unsafe { SetTimer(None, 0, 15, Some(animate)) };
}

/// Twenty frames, each a little lighter.
unsafe extern "system" fn animate(_: HWND, _: u32, timer: usize, _: u32) {
    let Some((probe, shade)) = ANIMATION.take() else {
        return;
    };
    let pixels = [shade, shade, shade, 255].repeat((SIZE[0] * SIZE[1]) as usize);
    probe.frame(
        Frame::from_bgra(SIZE[0], SIZE[1], [96.0; 2], pixels).unwrap(),
        PLACE,
    );
    SHADE.set(shade);
    if shade < 20 {
        ANIMATION.set(Some((probe, shade + 1)));
    } else {
        unsafe { KillTimer(None, timer).unwrap() };
    }
}

thread_local! {
    static SHADE: Cell<u8> = const { Cell::new(0) };
    static SAVED: Cell<bool> = const { Cell::new(false) };
}

impl Driver for Screen {
    fn controls(&self) -> Vec<Control> {
        let mut controls = vec![
            Control::new(
                "switch",
                "button",
                "Switch <b>on</b>",
                Rect::new(20, 20, 120, 40),
            )
            .state(match SHADE.get() {
                0 => json!({ "on": self.on.get() }),
                shade => json!({ "on": self.on.get(), "shade": shade }),
            }),
        ];
        if self.extra.get() {
            controls.push(Control::new(
                "extra",
                "text",
                "Extra",
                Rect::new(20, 80, 50, 20),
            ));
        }
        if self.wide.get() {
            controls.push(Control::new(
                "wide",
                "button",
                "Wide",
                Rect::new(280, 80, 80, 20),
            ));
        }
        if SAVED.get() {
            let place = Rect::new(20, 120, 90, 20);
            controls.push(Control::new("status", "text", "Saved: 3 notes", place));
        }
        controls
    }

    fn perform(&self, action: &Action) -> Result<()> {
        match action {
            Action::Click(_) => {
                self.on.set(!self.on.get());
                self.draw(false);
            }
            Action::Theme { dark } => {
                self.dark.set(*dark);
                self.draw(false);
            }
            Action::Resize { width, height } => {
                let flags = SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER;
                let (width, height) = (*width as i32, *height as i32);
                unsafe { SetWindowPos(self.window, None, 0, 0, width, height, flags)? };
                self.draw(false);
            }
            Action::Key(key) => match key.as_str() {
                "Wide" => self.wide.set(true),
                // As an app does that saves in the background: well after it
                // has come to rest.
                "Save" => {
                    unsafe extern "system" fn saved(_: HWND, _: u32, timer: usize, _: u32) {
                        SAVED.set(true);
                        let _ = unsafe { KillTimer(None, timer) };
                    }
                    unsafe { SetTimer(None, 0, 700, Some(saved)) };
                }
                // One colour, as a window has that did not draw.
                "Empty" => {
                    let [width, height] = self.size();
                    let pixels = vec![255; (width * height * 4) as usize];
                    let frame = Frame::from_bgra(width, height, [96.0; 2], pixels).unwrap();
                    self.empty.set(true);
                    self.probe.frame(frame, PLACE);
                }
                "Insert" => self.extra.set(!self.extra.get()),
                "Quit" => unsafe { PostQuitMessage(0) },
                "QuitBadly" => unsafe { PostQuitMessage(3) },
                "QuitSoon" => {
                    unsafe extern "system" fn quit(_: HWND, _: u32, _: usize, _: u32) {
                        std::process::exit(5);
                    }
                    unsafe { SetTimer(None, 0, 800, Some(quit)) };
                }
                "BadFrame" => {
                    let place = Placement {
                        x: i32::MAX,
                        ..PLACE
                    };
                    let frame = Frame::from_bgra(1, 1, [96.0; 2], vec![0; 4]).unwrap();
                    self.probe.frame(frame, place);
                }
                "Slow" => (0..5).for_each(|index| {
                    self.draw(index == 2);
                    std::thread::sleep(Duration::from_millis(80));
                }),
                "Nothing" => {}
                // Goes on with its work, but shows nothing any more.
                "Hide" => {
                    let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
                }
                // Moves for a while after the step.
                "Animate" => {
                    start_animation(&self.probe);
                }
                "Redraw" => self.draw(false),
                "Mark" => self.draw(true),
                // One wrong frame among steady ones.
                "Flash" => {
                    for index in 0..9 {
                        self.draw(index == 4);
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                "Steady" => (0..9).for_each(|_| {
                    self.draw(false);
                    std::thread::sleep(Duration::from_millis(5));
                }),
                "Crash" => {
                    println!("about to crash");
                    std::io::stdout().flush().unwrap();
                    unsafe { std::ptr::null_mut::<u32>().write_volatile(1) };
                }
                "Hang" => {
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_secs(120) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                other => return Err(format!("no key {other}").into()),
            },
            other => return Err(format!("{other} is not supported").into()),
        }
        Ok(())
    }

    fn paint(&self) {
        self.draw(false);
    }
}
