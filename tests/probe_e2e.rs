#[cfg(windows)]
#[path = "../examples/panel.rs"]
mod panel;

#[cfg(windows)]
mod tests {
    use std::{
        ffi::OsStr,
        fs::{self, File},
        io::BufReader,
        path::Path,
        process::Command,
        time::Duration,
    };

    use serde_json::{Value, json};
    use winstage::{
        Probe, RecordingReader, Result, Step,
        hidden_desktop::{Options, Outcome, require_probe_desktop, run_with},
    };

    const SCRIPT: &str = concat!(
        "wait:330\npicture:light\nhover:personal\npicture:hover\n",
        "mouse-down:personal\nclick:personal\nfocus:query\ntype:Review: toolbar\n",
        "key:Backspace\nclick:theme\npicture:dark\n",
        "scroll:0,-120\nresize:412x382\npicture:resize\n",
    );

    pub fn run() -> Result<()> {
        if std::env::args().any(|arg| arg == "--panel") {
            require_probe_desktop()?;
            if let Some(path) = std::env::args_os()
                .skip_while(|arg| arg != "--baseline")
                .nth(1)
            {
                let expected = Pixels::read(Path::new(&path))?;
                let fault = std::env::var_os("PANEL_FAULT").is_some();
                for (index, frame) in super::panel::baseline()?.iter().enumerate() {
                    assert_eq!(frame.size(), expected.size);
                    let pixels = frame.bgra().as_chunks::<4>().0;
                    if fault && index == 1 {
                        assert_eq!(pixels[70 * 440 + 45], [0x63, 0x4b, 0xe3, 0xff]);
                        continue;
                    }
                    for (index, (bgra, rgba)) in pixels
                        .iter()
                        .zip(expected.rgba.as_chunks::<4>().0)
                        .enumerate()
                    {
                        assert_eq!([bgra[2], bgra[1], bgra[0], bgra[3]], *rgba, "pixel {index}");
                    }
                }
                return Ok(());
            }
            if std::env::args().any(|arg| arg == "--inert") {
                assert!(Probe::from_env()?.is_none());
            }
            return super::panel::main();
        }

        step_syntax();
        let out = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("probe-e2e-{}", std::process::id()));
        fs::create_dir(&out)?;
        println!("Panel test pictures at {}", out.display());

        // One launch for each part, all at once: most of the time is waiting.
        std::thread::scope(|scope| {
            let parts = [main_steps, closed, failures, no_gdi].map(|part| {
                let out = &out;
                scope.spawn(move || part(out).unwrap())
            });
            for part in parts {
                part.join().unwrap();
            }
        });
        without_the_command(&out)?;
        fs::remove_dir_all(out)?;
        println!("panel tests passed");
        Ok(())
    }

    fn main_steps(out: &Path) -> Result<()> {
        let script = out.join("steps.txt");
        fs::write(&script, SCRIPT)?;
        let steps = ["--record", "--steps", script.to_str().unwrap()];
        let report = launch(out, "main", &steps, &[]);
        assert_eq!(report["ok"], true, "{report:#}");
        let steps = report["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 14, "{report}");
        assert!(steps.iter().all(|step| step["ok"] == true), "{report}");
        for (step, id, name, value) in [
            (2, "personal", "hovered", json!(true)),
            (4, "personal", "pressed", json!(true)),
            (5, "personal", "selected", json!(true)),
            (7, "query", "value", json!("Review: toolbar")),
            (8, "query", "value", json!("Review: toolba")),
            (9, "theme", "dark", json!(true)),
        ] {
            let changed = steps[step]["changed"].as_array().unwrap();
            let control = changed.iter().find(|control| control["id"] == id).unwrap();
            assert_eq!(control["state"][name], value, "{report:#}");
        }
        assert_eq!(steps[11]["changed"][1]["state"]["selected"], true);
        let mut recording = RecordingReader::open(report["recording"].as_str().unwrap())?;
        let frames = recording.info();
        assert!(frames.len() > 4);
        assert!(frames.iter().all(|frame| frame.placement.visible));
        let dark_frame = frames
            .iter()
            .find(|frame| frame.label.as_deref() == Some("dark"))
            .unwrap();
        assert!(frames[0].placement.y > dark_frame.placement.y);
        assert_eq!(frames[0].size, [392, 280]);
        assert_eq!(dark_frame.size, [440, 388]);
        let dark_frame = recording.frame(dark_frame.index)?;
        assert_eq!(&dark_frame.bgra()[..4], &[36, 33, 25, 255]);
        let light = Pixels::open(&steps[1])?;
        let hover = Pixels::open(&steps[3])?;
        let dark = Pixels::open(&steps[10])?;
        let resized = Pixels::open(&steps[13])?;
        assert_eq!(light.size, [440, 388]);
        assert_eq!(dark.size, light.size);
        assert_eq!(resized.size, [412, 382]);
        assert_eq!(light.at(4, 4), [244, 247, 242, 255]);
        assert_eq!(dark.at(4, 4), [25, 33, 36, 255]);
        assert_eq!(light.at(350, 264), [255, 255, 255, 255]);
        assert_eq!(hover.at(350, 264), [224, 241, 233, 255]);
        assert_eq!(dark.at(350, 264), [48, 79, 73, 255]);
        assert_eq!(resized.at(350, 319), [48, 79, 73, 255]);
        assert!(light.changed(&hover) > 10_000);
        assert!(light.changed(&dark) > 150_000);

        Ok(())
    }

    /// The app's own loop takes F5, and Escape closes the panel.
    fn closed(out: &Path) -> Result<()> {
        let steps = [
            "--record",
            "wait:330",
            "key:F5",
            "picture:dark",
            "key:Escape",
        ];
        let report = launch(out, "closed", &steps, &[]);
        assert_eq!(
            (&report["ok"], &report["exit_code"]),
            (&json!(true), &json!(0)),
            "{report:#}"
        );
        let steps = report["steps"].as_array().unwrap();
        assert_eq!(steps[1]["changed"][0]["state"]["dark"], true, "{report:#}");
        assert_eq!(steps[3]["note"], "The app closed.");
        let dark = Pixels::open(&steps[2])?;
        assert_eq!(dark.at(4, 4), [25, 33, 36, 255]);
        // The panel closed it itself.
        assert_eq!(report["complete"], true, "{report:#}");
        Ok(())
    }

    fn failures(out: &Path) -> Result<()> {
        for (name, step, flags, expected) in [
            (
                "unknown",
                "click:missing",
                &[][..],
                "no control \"missing\"",
            ),
            ("failure", "key:Invalid", &[], "unknown key \"Invalid\""),
            (
                "panic",
                "key:Panic",
                &["--panic-on-key"],
                "panel driver fixture panic",
            ),
        ] {
            let report = launch(out, name, &["click:reset", step, "click:theme"], flags);
            let steps = report["steps"].as_array().unwrap();
            assert_eq!(
                (steps.len(), &steps[0]["ok"]),
                (2, &json!(true)),
                "{report:#}"
            );
            assert_eq!(steps[1]["ok"], false, "{report:#}");
            assert!(
                steps[1]["error"].as_str().unwrap().contains(expected),
                "{report:#}"
            );
            assert_eq!(report["not_run"], json!(["click:theme"]));
            let code = report["exit_code"].as_u64();
            assert_eq!(
                code.is_some_and(|code| code != 0),
                name == "panic",
                "{report:#}"
            );
        }
        Ok(())
    }

    fn no_gdi(out: &Path) -> Result<()> {
        let report = launch(out, "no-gdi", &["wait:330", "picture:bad"], &["--no-gdi"]);
        let error = report["steps"][1]["error"].as_str().unwrap();
        for part in [
            "D2DERR_TARGET_NOT_GDI_COMPATIBLE (0x8899001A)",
            "D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE",
            "D2D1_RENDER_TARGET_PROPERTIES.usage",
        ] {
            assert!(error.contains(part), "{report:#}");
        }
        assert!(!out.join("no-gdi/pictures").exists());
        Ok(())
    }

    /// The probe takes no part, and leaves no trace.
    fn without_the_command(out: &Path) -> Result<()> {
        let start = |name: &str, flags: &[&str], seconds| {
            let folder = out.join(name);
            fs::create_dir(&folder)?;
            let diagnostics = File::create(out.join(format!("{name}.log")))?;
            let args: Vec<_> = [&["--panel"], flags]
                .concat()
                .into_iter()
                .map(OsStr::new)
                .collect();
            let mut options = Options::default();
            let fault = flags.contains(&"--fault").then_some(OsStr::new("2"));
            let env = [(OsStr::new("PANEL_FAULT"), fault)];
            options.env = &env;
            options.dir = Some(&folder);
            options.timeout = Duration::from_secs(seconds);
            options.output = Some(&diagnostics);
            let outcome = run_with(&std::env::current_exe()?, &args, &options)?;
            assert_eq!(folder.read_dir()?.count(), 0);
            Result::Ok(outcome)
        };
        assert_eq!(start("inert", &["--inert"], 2)?, Outcome::TimedOut);
        assert_eq!(fs::metadata(out.join("inert.log"))?.len(), 0);
        let light = out.join("main/pictures/light.png");
        let flags = ["--baseline", light.to_str().unwrap(), "--fault"];
        assert_eq!(start("baseline", &flags[..2], 20)?, Outcome::Exited(0));
        assert_eq!(start("fault", &flags, 20)?, Outcome::Exited(0));
        Ok(())
    }

    fn step_syntax() {
        for valid in [
            "click:row:1",
            "hover:row",
            "mouse-down:row",
            "focus:row",
            "type: a:b ",
            "type:",
            "key:Escape",
            "scroll:-12,3",
            "resize:240x180",
            "wait:0",
            "picture:Panel 1",
        ] {
            assert_eq!(valid.parse::<Step>().unwrap().to_string(), valid);
        }
        for invalid in [
            "wait:-1",
            "resize:0x10",
            "resize:10x2147483648",
            "scroll:1",
            "unknown:x",
            "picture:../bad",
            "picture:a/b",
            "picture:a\\b",
            "picture:c:bad",
            "picture:NUL.txt",
            "picture:COM¹",
            "picture:..",
            "picture:",
            "type:two\nlines",
        ] {
            assert!(invalid.parse::<Step>().is_err(), "{invalid}");
        }
    }

    fn launch(root: &Path, name: &str, steps: &[&str], flags: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_winstage"))
            .args(["run", "--json", "--out"])
            .arg(root.join(name))
            .args(steps)
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .arg("--panel")
            .args(flags)
            .output()
            .unwrap();
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)))
    }

    struct Pixels {
        size: [u32; 2],
        rgba: Vec<u8>,
    }

    impl Pixels {
        fn open(step: &Value) -> Result<Self> {
            Self::read(Path::new(step["picture"].as_str().unwrap()))
        }

        fn read(path: &Path) -> Result<Self> {
            let mut png = png::Decoder::new(BufReader::new(File::open(path)?)).read_info()?;
            let mut rgba = vec![0; png.output_buffer_size().unwrap()];
            let info = png.next_frame(&mut rgba)?;
            assert_eq!(info.color_type, png::ColorType::Rgba);
            Ok(Self {
                size: [info.width, info.height],
                rgba,
            })
        }

        fn at(&self, x: u32, y: u32) -> [u8; 4] {
            let index = ((y * self.size[0] + x) * 4) as usize;
            self.rgba[index..index + 4].try_into().unwrap()
        }

        fn changed(&self, other: &Self) -> usize {
            assert_eq!(self.size, other.size);
            self.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .zip(other.rgba.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        }
    }
}

#[cfg(windows)]
fn main() -> winstage::Result<()> {
    tests::run()
}

#[cfg(not(windows))]
fn main() {}
