#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod windows_example {
    use std::{ffi::OsStr, path::Path, time::Duration};

    use windows::{
        Win32::{
            Foundation::*,
            Graphics::{
                Direct2D::{Common::*, *},
                Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::*,
        },
        core::{Interface, w},
    };
    use winstage::{Frame, Result, hidden_desktop};

    pub fn run() -> Result<()> {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        match args.as_slice() {
            [mode, output, quote_check] if mode == "--child" => {
                assert_eq!(quote_check, r#"a space " and trailing \"#);
                child(Path::new(output))
            }
            [mode] if mode == "--timeout" => {
                hidden_desktop::require_probe_desktop()?;
                std::thread::sleep(Duration::from_secs(60));
                Ok(())
            }
            [] => parent(),
            _ => Err("unexpected example arguments".into()),
        }
    }

    fn parent() -> Result<()> {
        let exe = std::env::current_exe()?;
        let output =
            std::env::temp_dir().join(format!("winstage example {}.png", std::process::id()));
        let result = launch(
            &exe,
            &[
                OsStr::new("--child"),
                output.as_os_str(),
                OsStr::new(r#"a space " and trailing \"#),
            ],
            Duration::from_secs(15),
        )?;
        assert_eq!(result, hidden_desktop::Outcome::Exited(0));
        let file = std::io::BufReader::new(std::fs::File::open(&output)?);
        let mut png = png::Decoder::new(file).read_info()?;
        let mut pixels = vec![0; png.output_buffer_size().unwrap()];
        let info = png.next_frame(&mut pixels)?;
        assert_eq!([info.width, info.height], [64, 48]);
        assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
        std::fs::remove_file(output)?;

        let timed = launch(&exe, &[OsStr::new("--timeout")], Duration::from_millis(150))?;
        assert_eq!(timed, hidden_desktop::Outcome::TimedOut);
        error_mode(&exe)?;
        println!("Hidden HWND capture, PNG and process timeout passed.");
        Ok(())
    }

    fn launch(exe: &Path, args: &[&OsStr], timeout: Duration) -> Result<hidden_desktop::Outcome> {
        let mut options = hidden_desktop::Options::default();
        options.timeout = timeout;
        hidden_desktop::run_with(exe, args, &options)
    }

    /// A missing DLL ends the app instead of opening a box, and the mode that
    /// takes is not left behind here.
    fn error_mode(exe: &Path) -> Result<()> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetErrorMode() -> u32;
            fn SetErrorMode(mode: u32) -> u32;
        }
        // Not the default, and without the flag that keeps boxes away.
        const MODE: u32 = 2;
        unsafe { SetErrorMode(MODE) };
        let mut bytes = std::fs::read(exe)?;
        let name = b"KERNEL32.dll\0";
        let place = |at: &usize| bytes[*at..].starts_with(name);
        let places: Vec<_> = (0..bytes.len()).filter(place).collect();
        assert!(!places.is_empty());
        for at in places {
            bytes[at..at + 8].copy_from_slice(b"NOSUCH32");
        }
        let broken =
            std::env::temp_dir().join(format!("winstage no dll {}.exe", std::process::id()));
        std::fs::write(&broken, bytes)?;
        let missing = launch(&broken, &[], Duration::from_secs(10));
        std::fs::write(&broken, "not an app")?;
        let refused = launch(&broken, &[], Duration::from_secs(10));
        std::fs::remove_file(broken)?;
        assert_eq!(missing?, hidden_desktop::Outcome::Exited(0xc000_0135));
        assert!(refused.is_err());
        assert_eq!(unsafe { GetErrorMode() }, MODE);
        Ok(())
    }

    fn child(output: &Path) -> Result<()> {
        hidden_desktop::require_probe_desktop()?;
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("winstage example");
            let window_class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&window_class), 0);
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE,
                class,
                class,
                WS_POPUP,
                0,
                0,
                64,
                48,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let window = Window(hwnd);
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: window.0,
                pixelSize: D2D_SIZE_U {
                    width: 64,
                    height: 48,
                },
                ..Default::default()
            };
            let target = factory.CreateHwndRenderTarget(&props, &hwnd_props)?;
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F {
                r: 1.0,
                a: 1.0,
                ..Default::default()
            }));
            let frame = Frame::from_d2d(target.as_raw());
            target.EndDraw(None, None)?;
            frame?.save_png(output)?;
            assert!(!IsWindowVisible(window.0).as_bool());
            Ok(())
        }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    struct Window(HWND);

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }
}

#[cfg(windows)]
fn main() -> winstage::Result<()> {
    windows_example::run()
}
