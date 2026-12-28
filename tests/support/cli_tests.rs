use std::{
    ffi::OsStr,
    fs::{self, File},
    os::windows::process::CommandExt,
    panic::catch_unwind,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use serde_json::Value;
use windows::{
    Win32::{
        Foundation::{CloseHandle, LPARAM, WAIT_OBJECT_0},
        System::{
            StationsAndDesktops::{EnumDesktopsW, GetProcessWindowStation},
            Threading::*,
        },
    },
    core::{BOOL, PCWSTR},
};
use winstage::hidden_desktop::{Options, Outcome, run_with};

pub type Case = (&'static str, fn(&Path));

const CASES: &[Case] = &[
    ("steps_and_pictures", steps_and_pictures),
    ("no_steps", no_steps),
    ("failed_step", failed_step),
    ("steps_without_effect", steps_without_effect),
    ("crash", crash),
    ("timeout", timeout),
    ("app_that_stays_open", app_that_stays_open),
    ("app_without_a_window", app_without_a_window),
    ("arguments_and_environment", arguments_and_environment),
    ("wrong_use", wrong_use),
    ("output_folders", output_folders),
    ("blip", blip),
    ("nothing_to_check", nothing_to_check),
    ("ctrl_break_ends_everything", ctrl_break_ends_everything),
    (
        "killed_command_ends_everything",
        killed_command_ends_everything,
    ),
    ("killed_host_ends_everything", killed_host_ends_everything),
    ("library_options", library_options),
    ("a_step_that_closes_the_app", a_step_that_closes_the_app),
    ("child_processes_take_no_part", child_processes_take_no_part),
    ("a_spoiled_recording", a_spoiled_recording),
    ("a_probe_left_to_the_end", a_probe_left_to_the_end),
    (
        "frames_that_cannot_be_captured",
        frames_that_cannot_be_captured,
    ),
    ("too_slow_to_judge", too_slow_to_judge),
    ("no_room_for_the_report", no_room_for_the_report),
    ("text_for_people", text_for_people),
    ("checks_in_a_run", checks_in_a_run),
];

/// Counts the handles of this process, so it runs when nothing else does.
const ALONE: Case = ("a_hundred_runs", a_hundred_runs);

/// Runs the cases side by side. An argument picks those whose name contains it.
pub fn main() {
    let filter = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
    let root = std::env::temp_dir().join(format!("winstage tests ü {}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let chosen: Vec<_> = CASES
        .iter()
        .chain(super::sessions::CASES)
        .chain(super::mcp::CASES)
        .filter(|(name, _)| filter.as_ref().is_none_or(|filter| name.contains(filter)))
        .collect();
    // Enough to be quick, and few enough to leave the PC usable.
    let next = AtomicUsize::new(0);
    let failed: Vec<_> = std::thread::scope(|scope| {
        let work = || {
            let mut failed = Vec::new();
            while let Some(&&(name, case)) = chosen.get(next.fetch_add(1, Ordering::Relaxed)) {
                let folder = root.join(name);
                fs::create_dir(&folder).unwrap();
                let start = Instant::now();
                if catch_unwind(|| case(&folder)).is_err() {
                    failed.push(name);
                }
                if start.elapsed() > Duration::from_secs(8) {
                    println!("{name} took {:.0?}", start.elapsed());
                }
            }
            failed
        };
        let running: Vec<_> = (0..10).map(|_| scope.spawn(work)).collect();
        let done = running.into_iter();
        done.flat_map(|worker| worker.join().unwrap()).collect()
    });
    if !failed.is_empty() {
        eprintln!("failed: {failed:?}");
    }
    let alone = filter.is_none_or(|filter| ALONE.0.contains(&filter));
    let passed = failed.is_empty() && (!alone || catch_unwind(|| ALONE.1(&root)).is_ok());
    let kept = fs::remove_dir_all(&root).is_err();
    if !passed {
        std::process::exit(1);
    }
    assert!(!kept, "{} is still in use", root.display());
    println!("{} command tests passed", chosen.len() + usize::from(alone));
}

pub struct Answer {
    pub code: i32,
    pub json: Value,
}

impl Answer {
    pub fn problem(&self) -> &str {
        assert_eq!(self.json["ok"], false, "{}", self.json);
        assert_eq!(
            self.json["problems"].as_array().unwrap().len(),
            1,
            "{}",
            self.json
        );
        self.json["problems"][0].as_str().unwrap()
    }

    pub fn path(&self, name: &str) -> PathBuf {
        let path = PathBuf::from(
            self.json[name]
                .as_str()
                .unwrap_or_else(|| panic!("no {name}: {}", self.json)),
        );
        assert!(path.is_absolute());
        path
    }
}

pub fn command(folder: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_winstage"));
    command
        .current_dir(folder)
        .env("TEMP", folder)
        .env("TMP", folder)
        .stdin(Stdio::null());
    command
}

/// Every answer has to be one JSON document, whatever happened.
pub fn answer(command: &mut Command) -> Answer {
    let output = command.output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    Answer {
        code: output.status.code().unwrap(),
        json: serde_json::from_str(&stdout).unwrap_or_else(|error| panic!("{error}: {stdout}")),
    }
}

fn run(folder: &Path, options: &[&str], app: &[&str]) -> Answer {
    answer(
        command(folder)
            .args(options)
            .args(["--json", "--"])
            .arg(std::env::current_exe().unwrap())
            .arg("--app")
            .args(app),
    )
}

fn steps_and_pictures(folder: &Path) {
    fs::create_dir(folder.join("target")).unwrap();
    let answer = run(
        folder,
        &[
            "run",
            "picture:before",
            "click:switch",
            "key:Insert",
            "key:Insert",
            "picture:after",
        ],
        &["probed"],
    );
    let json = &answer.json;
    assert_eq!((answer.code, &json["ok"]), (0, &true.into()), "{json}");
    assert_eq!(answer.path("out"), folder.join(r"target\winstage\run-1"));
    let steps = json["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 5);
    assert_eq!(steps[1]["changed"][0]["id"], "switch");
    assert_eq!(
        steps[1]["changed"][0]["state"],
        serde_json::json!({ "on": true })
    );
    assert_eq!(steps[2]["added"][0]["id"], "extra");
    assert_eq!(steps[3]["removed"][0]["id"], "extra");
    assert!(steps.iter().all(|step| step.get("controls").is_none()));
    assert_eq!(json["controls"][0]["state"]["on"], true);
    for (step, color) in [(0, [0x2c, 0x6a, 0xc8]), (4, [0x2e, 0x9a, 0x3c])] {
        let path = Path::new(steps[step]["picture"].as_str().unwrap());
        assert!(path.is_absolute());
        let mut png = png::Decoder::new(std::io::BufReader::new(File::open(path).unwrap()))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; png.output_buffer_size().unwrap()];
        png.next_frame(&mut pixels).unwrap();
        let at = (30 * 320 + 30) * 4;
        assert_eq!(pixels[at..at + 3], color);
    }
    let saved: Value =
        serde_json::from_slice(&fs::read(answer.path("out").join("result.json")).unwrap()).unwrap();
    assert_eq!(&saved, json);
    let report = fs::read_to_string(answer.path("report")).unwrap();
    assert!(report.contains("Switch &lt;b&gt;on&lt;/b&gt;") && !report.contains("<b>on</b>"));
    assert_eq!(report.matches("<img").count(), 2);
    let again = run(folder, &["run"], &["probed"]);
    assert_eq!(again.path("out"), folder.join(r"target\winstage\run-2"));
}

/// Whether the app starts is worth a run, too.
fn no_steps(folder: &Path) {
    let start = Instant::now();
    let answer = run(folder, &["run", "--record"], &["probed", "stay"]);
    assert_eq!(answer.code, 0, "{}", answer.json);
    assert_eq!(answer.json["controls"][0]["id"], "switch");
    assert_eq!(answer.json.get("steps"), None);
    assert_eq!(answer.json["complete"], true);
    assert!(start.elapsed() < Duration::from_secs(20));
}

fn failed_step(folder: &Path) {
    let answer = run(folder, &["run", "click:nope", "wait:1"], &["probed"]);
    assert_eq!(answer.code, 1);
    assert!(
        answer.problem().contains("Step 1, click:nope, failed"),
        "{}",
        answer.problem()
    );
    assert!(
        answer.problem().contains("There are switch"),
        "{}",
        answer.problem()
    );
    assert_eq!(answer.json["not_run"], serde_json::json!(["wait:1"]));
}

fn steps_without_effect(folder: &Path) {
    let steps = [
        "key:Redraw",
        "key:Redraw",
        "key:Mark",
        "key:Nothing",
        "wait:1",
        "key:Nothing",
        "picture:later",
        "click:switch",
    ];
    let notes = |options: &[&str]| {
        let answer = run(folder, &[options, &steps].concat(), &["probed"]);
        assert_eq!((answer.code, &answer.json["ok"]), (0, &true.into()));
        assert_eq!(answer.json.get("problems"), None);
        let report = fs::read_to_string(answer.path("report")).unwrap();
        let steps = answer.json["steps"].as_array().unwrap();
        steps
            .iter()
            .map(|step| {
                let note = step.get("note")?.as_str().unwrap();
                assert!(report.contains(note));
                for part in [
                    "drawn pixels are as before",
                    "frames are missing",
                    "needs --record",
                ] {
                    if note.contains(part) {
                        return Some(part);
                    }
                }
                panic!("{note}")
            })
            .collect::<Vec<_>>()
    };
    let unseen = Some("needs --record");
    assert_eq!(
        notes(&["run"]),
        [unseen, unseen, unseen, unseen, None, unseen, None, None]
    );
    let same = Some("drawn pixels are as before");
    // The picture after the last key:Nothing draws the screen without its mark.
    assert_eq!(
        notes(&["run", "--record"]),
        [
            Some("frames are missing"),
            same,
            None,
            same,
            None,
            None,
            None,
            None
        ]
    );
}

fn crash(folder: &Path) {
    let answer = run(folder, &["run", "click:switch", "key:Crash"], &["probed"]);
    assert_eq!(answer.code, 1);
    assert!(
        answer
            .problem()
            .contains("0xC0000005 (access violation) in step 2, key:Crash"),
        "{}",
        answer.problem()
    );
    assert_eq!(answer.json["steps"].as_array().unwrap().len(), 1);
    assert_eq!(
        answer.json["app_output_end"],
        serde_json::json!(["ready", "about to crash"])
    );
    assert_eq!(
        fs::read_to_string(answer.path("app_output"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

fn timeout(folder: &Path) {
    let start = Instant::now();
    let answer = run(
        folder,
        &["run", "--timeout", "1.5", "key:Hang"],
        &["probed"],
    );
    assert_eq!(answer.code, 1);
    assert!(
        answer.problem().contains("in step 1 of 1, key:Hang"),
        "{}",
        answer.problem()
    );
    assert!(answer.json.get("exit_code").is_none());
    assert!(start.elapsed() < Duration::from_secs(20));

    let answer = run(folder, &["run", "--timeout", "1.5"], &["sleep"]);
    assert_eq!(answer.code, 1);
    assert!(
        answer.problem().contains("ended after 1.5 s."),
        "{}",
        answer.problem()
    );
    let line = answer.json["app_output_end"][0].as_str().unwrap();
    assert_gone(line);
}

fn app_that_stays_open(folder: &Path) {
    let start = Instant::now();
    let answer = run(
        folder,
        &["run", "--flicker", "key:Steady"],
        &["probed", "stay"],
    );
    assert_eq!(answer.code, 0, "{}", answer.json);
    assert!(answer.json.get("exit_code").is_none());
    assert_eq!(answer.json["flicker_count"], 0);
    assert!(start.elapsed() < Duration::from_secs(20));
    let failed = run(
        folder,
        &["run", "click:nope", "wait:5"],
        &["probed", "stay"],
    );
    assert_eq!(failed.code, 1);
    assert!(failed.problem().contains("click:nope"));
    // It draws three more frames after its last step and is then ended.
    let recorded = run(
        folder,
        &["run", "--record", "click:switch"],
        &["probed", "stay"],
    );
    let json = &recorded.json;
    assert_eq!(recorded.code, 0, "{json}");
    assert_eq!(
        (&json["frames"], &json["complete"]),
        (&1.into(), &true.into())
    );
}

fn app_without_a_window(folder: &Path) {
    let answer = run(folder, &["run", "--flicker", "click:a"], &["plain"]);
    assert_eq!(answer.code, 2);
    assert!(
        answer.problem().contains("before it showed a window"),
        "{}",
        answer.problem()
    );
    let answer = run(folder, &["run"], &["broken"]);
    assert_eq!(answer.code, 1);
    assert!(
        answer.problem().contains("exit code 3"),
        "{}",
        answer.problem()
    );
    assert_eq!(
        answer.json["app_output_end"][0],
        "cannot find settings.toml"
    );
}

fn arguments_and_environment(folder: &Path) {
    let args = [
        "echo",
        "a b",
        "",
        r#"q"uote"#,
        r"trailing\",
        r#"\\"x\\"#,
        "ü 漢",
    ];
    let answer = answer(
        command(folder)
            .env("WINSTAGE_RECORD", "1")
            .args(["run", "--json", "--env", "greeting=a=b c", "--"])
            .arg(std::env::current_exe().unwrap())
            .arg("--app")
            .args(args),
    );
    let output = fs::read_to_string(answer.path("app_output")).unwrap();
    let mut expected: Vec<String> = args[1..].iter().map(|arg| format!("arg {arg}")).collect();
    expected.extend([
        format!("dir {}", folder.display()),
        r#"GREETING Some("a=b c")"#.into(),
        "WINSTAGE_RECORD None".into(),
        format!("USERPROFILE {:?}", std::env::var("USERPROFILE").ok()),
        "last".into(),
    ]);
    assert_eq!(output.lines().collect::<Vec<_>>(), expected);
}

fn wrong_use(folder: &Path) {
    for (args, expected) in [
        (&["run", "jump:x", "--", "missing.exe"][..], "jump"),
        (&["run", "--", "missing.exe"], "Build it first"),
        (&["flicker", "missing.wsr"], "--record makes one"),
        (
            &["frames", "missing.wsr", "--around", "1"],
            "--record makes one",
        ),
    ] {
        let plain = command(folder).args(args).output().unwrap();
        assert_eq!((plain.status.code(), plain.stdout.len()), (Some(2), 0));
        assert!(String::from_utf8_lossy(&plain.stderr).contains(expected));
        let mut args = args.to_vec();
        args.insert(1, "--json");
        let answer = answer(command(folder).args(args));
        assert_eq!(answer.code, 2);
        assert!(answer.problem().contains(expected), "{}", answer.problem());
    }
    fs::write(folder.join("not-an-app.exe"), "text").unwrap();
    let answer = answer(command(folder).args(["run", "--json", "--", "not-an-app"]));
    assert_eq!(answer.code, 2);
    assert!(
        answer.problem().contains("not an app this PC can run"),
        "{}",
        answer.problem()
    );
    let help = command(folder).arg("--help").output().unwrap();
    assert!(help.status.success() && help.stdout.starts_with(b"winstage:"));
}

fn output_folders(folder: &Path) {
    let keep = folder.join("mine");
    fs::create_dir(&keep).unwrap();
    fs::write(keep.join("notes.txt"), "keep").unwrap();
    let refused = run(folder, &["run", "--out", "mine"], &["probed"]);
    assert_eq!(refused.code, 2);
    assert!(refused.problem().contains("has files in it"));
    assert_eq!(fs::read_dir(&keep).unwrap().count(), 1);
    fs::write(folder.join("no-app.exe"), "text").unwrap();
    fs::create_dir(folder.join("empty")).unwrap();
    for (out, stays) in [("empty", true), ("fresh", false)] {
        let failed = answer_of(folder, &["run", "--out", out, "wait:1", "--", "no-app"]);
        assert_eq!(failed.code, 2);
        assert!(failed.problem().contains("not an app this PC can run"));
        let out = folder.join(out);
        assert_eq!(out.exists(), stays, "{}", out.display());
        assert!(!stays || fs::read_dir(out).unwrap().next().is_none());
    }
    let used = run(folder, &["run", "--out", r"new\deep"], &["probed"]);
    assert_eq!((used.code, used.path("out")), (0, folder.join(r"new\deep")));
}

fn blip(folder: &Path) {
    let answer = run(
        folder,
        &["run", "--flicker", "--out", "out", "key:Flash"],
        &["probed"],
    );
    let json = &answer.json;
    assert_eq!(answer.code, 1, "{json}");
    assert!(answer.problem().starts_with("Found 1 flicker"));
    assert_eq!((&json["frames"], &json["dropped"]), (&9.into(), &0.into()));
    let hit = &json["flickers"][0];
    assert_eq!(
        (&hit["index"], &hit["frames"], &hit["pixels"]),
        (&4.into(), &1.into(), &1800.into())
    );
    // On screen: the window sits at -40, 100.
    assert_eq!(
        (&hit["bounds"]["x"], &hit["bounds"]["y"]),
        (&140.into(), &220.into())
    );
    assert!(Path::new(hit["picture"].as_str().unwrap()).is_file());
    assert!(
        fs::read_to_string(answer.path("report"))
            .unwrap()
            .contains("Whole window")
    );

    let checked = answer_of(folder, &["flicker", r"out\recording.wsr"]);
    assert_eq!(checked.code, 1);
    assert_eq!(checked.json["flickers"][0]["index"], 4);
    let ignored = answer_of(
        folder,
        &["flicker", r"out\recording.wsr", "--ignore", "140,220,60,30"],
    );
    assert_eq!(
        (ignored.code, &ignored.json["flickers"]),
        (0, &serde_json::json!([]))
    );

    let frames = answer_of(folder, &["frames", r"out\recording.wsr", "--around", "4"]);
    assert_eq!(frames.code, 0, "{}", frames.json);
    assert!(frames.path("picture").is_file());
    let counts: Vec<_> = frames.json["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| frame["changed_pixels"].as_u64())
        .collect();
    assert_eq!(counts, [None, Some(0), Some(1800), Some(1800), Some(0)]);
    assert!(frames.json["area"]["width"].as_u64().unwrap() < 200);
    let full = answer_of(
        folder,
        &[
            "frames",
            r"out\recording.wsr",
            "--from",
            "0",
            "--to",
            "1",
            "--full",
            "--out",
            "full.png",
        ],
    );
    assert_eq!(full.json["area"]["width"], 320);
    assert!(folder.join("full.png").is_file());

    let steady = run(folder, &["run", "--flicker", "key:Steady"], &["probed"]);
    assert_eq!(
        (steady.code, &steady.json["flicker_count"]),
        (0, &0.into()),
        "{}",
        steady.json
    );
}

fn answer_of(folder: &Path, args: &[&str]) -> Answer {
    let (name, rest) = args.split_first().unwrap();
    answer(command(folder).args([name, "--json"]).args(rest))
}

fn nothing_to_check(folder: &Path) {
    let answer = run(folder, &["run", "--flicker", "key:Insert"], &["probed"]);
    assert_eq!(answer.code, 2, "{}", answer.json);
    assert!(
        answer.problem().contains("nothing was checked"),
        "{}",
        answer.problem()
    );
}

fn sleeper(folder: &Path) -> Command {
    let mut command = command(folder);
    command
        .args(["run", "--json", "--out", "out", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["--app", "sleep"])
        // Its own group, so the test can send Ctrl+Break to it alone.
        .creation_flags(CREATE_NEW_PROCESS_GROUP.0)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

/// The line the sleeping app writes once it runs.
fn sleeping_app(folder: &Path) -> String {
    let start = Instant::now();
    loop {
        let line = fs::read_to_string(folder.join(r"out\app-output.txt")).unwrap_or_default();
        if line.ends_with('\n') {
            return line.trim().into();
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the app did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn ctrl_break_ends_everything(folder: &Path) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
        fn GetConsoleCP() -> u32;
    }
    if unsafe { GetConsoleCP() } == 0 {
        println!("skipped ctrl_break_ends_everything: this test run has no console");
        return;
    }
    let child = sleeper(folder).spawn().unwrap();
    let app = sleeping_app(folder);
    const CTRL_BREAK: u32 = 1;
    assert_ne!(
        unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK, child.id()) },
        0
    );
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(json["problems"][0].as_str().unwrap().contains("Cancelled"));
    assert_gone(&app);
}

fn killed_command_ends_everything(folder: &Path) {
    let mut child = sleeper(folder).spawn().unwrap();
    let app = sleeping_app(folder);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_gone(&app);
}

/// Nobody has looked at the user's desktop then, and the command says so.
fn killed_host_ends_everything(folder: &Path) {
    let command = sleeper(folder).spawn().unwrap();
    let app = sleeping_app(folder);
    let host = parent_of(app.split(' ').next().unwrap().parse().unwrap());
    // Not the command itself, or the test shows nothing.
    assert_ne!(host, command.id());
    assert_eq!(parent_of(host), command.id());
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE, false, host).unwrap();
        TerminateProcess(process, 1).unwrap();
        CloseHandle(process).unwrap();
    }
    let start = Instant::now();
    let output = command.wait_with_output().unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(output.status.code(), Some(3));
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let harm = json["user_desktop"].as_str().unwrap();
    assert!(harm.contains("could not look"), "{harm}");
    assert_eq!(sleeping_app(folder), app, "what the app said is kept");
    assert_gone(&app);
}

fn parent_of(process: u32) -> u32 {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap();
        let mut next = Process32FirstW(all, &mut entry);
        while next.is_ok() && entry.th32ProcessID != process {
            next = Process32NextW(all, &mut entry);
        }
        CloseHandle(all).unwrap();
        next.expect("the process runs");
    }
    entry.th32ParentProcessID
}

fn a_step_that_closes_the_app(folder: &Path) {
    let done = run(
        folder,
        &["run", "--record", "click:switch", "key:Quit"],
        &["probed", "stay"],
    );
    assert_eq!(
        (done.code, &done.json["ok"]),
        (0, &true.into()),
        "{}",
        done.json
    );
    assert_eq!(done.json["steps"][1]["ok"], true);
    assert_eq!(done.json["steps"][1]["note"], "The app closed.");
    assert_eq!(done.json["steps"][0].get("note"), None);
    assert_eq!(done.json["controls"][0]["state"]["on"], true);
    for (steps, expected) in [
        (["key:Quit", "wait:1"], "before wait:1"),
        (["wait:1", "key:QuitBadly"], "exit code 3 in step 2"),
    ] {
        let answer = run(
            folder,
            &[&["run"], &steps[..]].concat(),
            &["probed", "stay"],
        );
        assert_eq!(answer.code, 1);
        assert!(answer.problem().contains(expected), "{}", answer.problem());
        assert_eq!(answer.json["not_run"].as_array().unwrap().len(), 1);
    }
}

fn child_processes_take_no_part(folder: &Path) {
    let answer = run(
        folder,
        &["run", "--record", "click:switch"],
        &["probed", "parent"],
    );
    assert_eq!(answer.code, 0, "{}", answer.json);
    let output = fs::read_to_string(answer.path("app_output")).unwrap();
    // The second one was given the variables again.
    let expected = [
        "ready",
        "child told: false, takes part: false",
        "child told: true, takes part: false",
    ];
    assert_eq!(output.lines().collect::<Vec<_>>(), expected);
    assert_eq!(answer.json["steps"].as_array().unwrap().len(), 1);
    assert_eq!(answer.json["frames"], 1);
}

fn a_spoiled_recording(folder: &Path) {
    let answer = run(
        folder,
        &["run", "--record", "click:switch", "key:Quit"],
        &["probed", "spoil"],
    );
    assert_eq!(answer.code, 2, "{}", answer.json);
    assert!(answer.problem().contains("not a winstage recording"));
}

fn a_probe_left_to_the_end(folder: &Path) {
    let answer = run(
        folder,
        &["run", "--record", "click:switch", "key:Quit"],
        &["careless"],
    );
    let json = &answer.json;
    assert_eq!((answer.code, &json["exit_code"]), (0, &0.into()), "{json}");
    assert_eq!(json["complete"], true, "{json}");
    let counts = ["frames", "dropped"].map(|name| json[name].as_u64().unwrap());
    assert_eq!(counts[0] + counts[1], 8, "{json}");
    assert!(counts[0] > 0);
}

fn frames_that_cannot_be_captured(folder: &Path) {
    let answer = run(
        folder,
        &[
            "run",
            "--flicker",
            "key:Steady",
            "key:BadFrame",
            "key:BadFrame",
            "picture:after",
            "key:Steady",
        ],
        &["probed"],
    );
    let json = &answer.json;
    assert_eq!(answer.code, 1, "{json}");
    let problems: Vec<_> = json["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| problem.as_str().unwrap())
        .collect();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(
        problems[0].contains("2 frames could not be captured. The first time: window position")
    );
    assert!(problems[1].contains("2 frames were dropped. A flicker there would be missed"));
    assert!(problems[1].contains("[profile.dev.package.winstage]"));
    assert_eq!((&json["frames"], &json["dropped"]), (&19.into(), &2.into()));
    assert_eq!(json["checked"]["gaps"], 1);
    assert!(Path::new(json["steps"][3]["picture"].as_str().unwrap()).is_file());
    let recording = answer.path("recording");
    let checked = answer_of(folder, &["flicker", recording.to_str().unwrap()]);
    assert_eq!(checked.code, 1);
    assert!(checked.problem().contains("2 frames were dropped"));
}

fn too_slow_to_judge(folder: &Path) {
    let answer = run(folder, &["run", "--flicker", "key:Slow"], &["probed"]);
    assert_eq!(answer.code, 2, "{}", answer.json);
    assert!(answer.problem().contains("nothing was checked"));
    assert!(answer.problem().contains("--max-ms"));
    let recording = answer.path("recording");
    let recording = recording.to_str().unwrap();
    let again = answer_of(folder, &["flicker", recording]);
    assert_eq!(again.code, 2);
    assert!(again.problem().contains("nothing was checked"));
    let patient = answer_of(folder, &["flicker", recording, "--max-ms", "200"]);
    assert_eq!(
        (patient.code, &patient.json["flickers"][0]["index"]),
        (1, &2.into())
    );
}

fn no_room_for_the_report(folder: &Path) {
    let answer = run(
        folder,
        &["run", "--flicker", "key:Flash"],
        &["probed", "block"],
    );
    let json = &answer.json;
    assert_eq!(
        (answer.code, &json["flicker_count"]),
        (1, &1.into()),
        "{json}"
    );
    let problems = json["problems"].to_string();
    assert!(problems.contains("Cannot save the pictures of flickers"));
    assert!(problems.contains("Cannot write report.html"));
    assert_eq!(json.get("report"), None);
    let saved = fs::read(answer.path("out").join("result.json")).unwrap();
    assert_eq!(&serde_json::from_slice::<Value>(&saved).unwrap(), json);
}

/// `line` holds a process and the desktop it ran on.
pub fn assert_gone(line: &str) {
    let (id, desktop) = line.split_once(' ').unwrap();
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, id.parse().unwrap()) };
    if let Ok(process) = process {
        let ended = unsafe { WaitForSingleObject(process, 5000) } == WAIT_OBJECT_0;
        unsafe { CloseHandle(process).unwrap() };
        assert!(ended, "process {id} is still running");
    }
    assert_no_desktops(&[desktop.into()]);
}

fn assert_no_desktops(names: &[String]) {
    unsafe extern "system" fn add(name: PCWSTR, names: LPARAM) -> BOOL {
        unsafe { (*(names.0 as *mut Vec<String>)).push(name.to_string().unwrap()) };
        true.into()
    }
    let start = Instant::now();
    loop {
        let mut present: Vec<String> = Vec::new();
        unsafe {
            EnumDesktopsW(
                Some(GetProcessWindowStation().unwrap()),
                Some(add),
                LPARAM(&raw mut present as isize),
            )
            .unwrap()
        };
        assert!(present.iter().any(|name| name == "Default"), "{present:?}");
        present.retain(|name| names.contains(name));
        if present.is_empty() {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "left behind: {present:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn library_options(folder: &Path) {
    let exe = std::env::current_exe().unwrap();
    let output = File::create(folder.join("output.txt")).unwrap();
    let env = [
        (OsStr::new("greeting"), Some(OsStr::new("hello"))),
        (OsStr::new("userprofile"), None),
    ];
    let mut options = Options::default();
    options.timeout = Duration::from_secs(20);
    options.env = &env;
    options.dir = Some(folder);
    options.output = Some(&output);
    let outcome = run_with(&exe, &["--app", "echo"].map(OsStr::new), &options).unwrap();
    assert_eq!(outcome, Outcome::Exited(0));
    let text = fs::read_to_string(folder.join("output.txt")).unwrap();
    assert!(
        text.contains(&format!("dir {}\n", folder.display())),
        "{text}"
    );
    assert!(text.contains("GREETING Some(\"hello\")\n"), "{text}");
    assert!(text.contains("USERPROFILE None\nlast\n"), "{text}");

    let start = Instant::now();
    options.timeout = Duration::from_millis(300);
    let outcome = run_with(&exe, &["--app", "sleep"].map(OsStr::new), &options).unwrap();
    assert_eq!(outcome, Outcome::TimedOut);
    assert!(start.elapsed() < Duration::from_secs(10));
}

/// Without --json, lines. What went wrong is among them.
fn text_for_people(folder: &Path) {
    let app = std::env::current_exe().unwrap();
    let output = command(folder)
        .args(["run", "click:switch", "picture:on", "click:nope", "--"])
        .arg(app)
        .args(["--app", "probed"])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        lines[0].starts_with("problem: Step 3, click:nope, failed: no control"),
        "{text}"
    );
    assert!(
        lines.contains(&r#"1 click:switch; ~ switch button "Switch <b>on</b>" on:true"#),
        "{text}"
    );
    assert!(
        lines.iter().any(|line| line.ends_with(r"pictures\on.png")),
        "{text}"
    );
    assert!(lines.last().unwrap().starts_with("report "), "{text}");
}

fn checks_in_a_run(folder: &Path) {
    let good = [
        "click:switch",
        "control:switch",
        "no-text:Saved",
        "key:QuitBadly",
        "exited:3",
    ];
    let fine = run(folder, &[&["run"], &good[..]].concat(), &["probed"]);
    assert_eq!(
        (fine.code, &fine.json["ok"]),
        (0, &true.into()),
        "{}",
        fine.json
    );
    assert_eq!(fine.json["steps"].as_array().unwrap().len(), 5);

    let bad = ["key:Insert", "text:Extras", "enabled:extra", "click:switch"];
    let wrong = run(folder, &[&["run"], &bad[..]].concat(), &["probed"]);
    assert_eq!(wrong.code, 1);
    let problem = wrong.problem();
    assert!(problem.contains("Step 2, text:Extras, failed"), "{problem}");
    assert!(problem.contains("extra text \"Extra\""), "{problem}");
    assert_eq!(wrong.json["not_run"], serde_json::json!(["click:switch"]));

    let other = run(folder, &["run", "key:Quit", "exited:3"], &["probed"]);
    assert_eq!(other.code, 1);
    assert!(
        other.problem().contains("exit code was 0"),
        "{}",
        other.problem()
    );
}

fn a_hundred_runs(folder: &Path) {
    let exe = std::env::current_exe().unwrap();
    let path = folder.join("names.txt");
    let output = File::create(&path).unwrap();
    let mut options = Options::default();
    options.timeout = Duration::from_secs(20);
    options.output = Some(&output);
    let mut handles = 0;
    for run in 0..100 {
        // The first ones load what Windows then keeps.
        if run == 10 {
            handles = handle_count();
        }
        let outcome = run_with(&exe, &["--app", "name"].map(OsStr::new), &options).unwrap();
        assert_eq!(outcome, Outcome::Exited(0), "run {run}");
    }
    let left = handle_count().saturating_sub(handles);
    assert!(left < 45, "{left} handles left open by 90 runs");
    let names: Vec<String> = fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(Into::into)
        .collect();
    let mut different = names.clone();
    different.sort();
    different.dedup();
    assert_eq!((names.len(), different.len()), (100, 100));
    assert_no_desktops(&names);
}

fn handle_count() -> u32 {
    let mut count = 0;
    unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count).unwrap() };
    count
}
