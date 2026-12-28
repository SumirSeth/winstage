//! Sessions: an app that stays open while commands come and go. Each case has
//! a folder of its own, and so do its sessions.

use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use super::cases::{Answer, Case, answer, assert_gone, command};

pub const CASES: &[Case] = &[
    ("session_look_and_do", look_and_do),
    ("session_text", text),
    ("session_waits_for_an_animation", waits_for_an_animation),
    ("session_app_that_ends", app_that_ends),
    ("session_app_that_hangs", app_that_hangs),
    ("session_killed_host", killed_host),
    ("session_tab_in_a_form", tab_in_a_form),
    ("session_two_commands_at_once", two_commands_at_once),
    ("session_second_open", second_open),
    ("session_opens_at_once", opens_at_once),
    ("session_name_of_another_app", name_of_another_app),
    ("session_closed_in_a_step", closed_in_a_step),
    ("session_command_that_left", command_that_left),
    ("session_app_that_cannot_open", app_that_cannot_open),
    ("session_is_idle", is_idle),
    ("session_many_at_the_pipe", many_at_the_pipe),
    ("session_output_is_let_go", output_is_let_go),
    ("session_of_another_folder", of_another_folder),
    ("session_app_without_the_library", app_without_the_library),
    ("session_dialog_in_front", dialog_in_front),
    (
        "session_hangs_without_the_library",
        hangs_without_the_library,
    ),
    ("session_checks", checks),
    ("session_checks_of_the_exit", checks_of_the_exit),
    ("session_kept_pictures", kept_pictures),
    ("session_looks", looks),
    ("session_hints", hints),
    ("session_close_waits_for_the_host", close_waits_for_the_host),
    ("session_host_is_hidden", host_is_hidden),
    ("session_harm", harm),
];

/// A copy of the test app with a name of its own, which names the session.
pub fn app(folder: &Path, name: &str) -> PathBuf {
    let app = folder.join(format!("{name}-{}.exe", std::process::id()));
    if !app.exists() {
        fs::copy(std::env::current_exe().unwrap(), &app).unwrap();
    }
    app
}

pub fn open(folder: &Path, app: &Path, args: &[&str]) -> Answer {
    answer(
        command(folder)
            .args(["open", "--json"])
            .arg(app)
            .arg("--app")
            .args(args),
    )
}

pub fn ask(folder: &Path, args: &[&str]) -> Answer {
    let (name, rest) = args.split_first().unwrap();
    answer(command(folder).args([name, "--json"]).args(rest))
}

fn close(folder: &Path) {
    assert_eq!(ask(folder, &["close"]).code, 0);
    assert_eq!(host_and_app(folder), Vec::<String>::new());
}

/// The sessions opened from this folder.
pub fn host_and_app(folder: &Path) -> Vec<String> {
    let sessions = ask(folder, &["sessions"]).json;
    let sessions = sessions["sessions"].as_array().unwrap().iter();
    sessions
        .filter(|session| session["dir"] == folder.to_str().unwrap())
        .map(|session| session["session"].as_str().unwrap().into())
        .collect()
}

fn look_and_do(folder: &Path) {
    let opened = open(folder, &app(folder, "Look"), &["probed", "stay"]);
    assert_eq!(opened.code, 0, "{}", opened.json);
    let name = format!("look-{}", std::process::id());
    assert_eq!(opened.json["session"], name);
    assert_eq!(opened.json["controls"][0]["id"], "switch");
    assert_eq!(opened.json["windows"][0]["title"], "Test app");
    let first = opened.path("picture");

    let same = ask(folder, &["look"]);
    assert_eq!(same.path("picture"), first);
    assert_eq!(same.json["same_picture"], true);

    // By its name, in any case.
    let done = ask(folder, &["do", "click:SWITCH <B>ON</B>"]);
    assert_eq!(done.code, 0, "{}", done.json);
    assert_eq!(done.json["changed"][0]["state"], json!({ "on": true }));
    assert_eq!(
        done.json["changed_area"],
        json!({ "x": 20, "y": 20, "width": 120, "height": 40 })
    );
    assert_ne!(done.path("picture"), first);
    assert!(
        first.is_file(),
        "an older picture is still there to compare"
    );
    assert_eq!(done.json.get("controls"), None);

    let nothing = ask(folder, &["do", "key:Nothing"]);
    assert_eq!(nothing.json["nothing_changed"], true, "{}", nothing.json);
    assert_eq!(nothing.json.get("picture"), None);

    let named = ask(folder, &["do", "click:switch", "picture:off", "key:Insert"]);
    let pictures = named.json["pictures"].as_array().unwrap();
    let off = &pictures[0];
    assert!(off["picture"].as_str().unwrap().ends_with("off.png"));
    assert_eq!(
        (&off["name"], &off["after_step"]),
        (&json!("off"), &json!(1))
    );
    // What came after it is in a picture of its own.
    assert!(named.path("picture").is_file(), "{}", named.json);
    assert_eq!(named.json["added"][0]["id"], "extra");

    let one = ask(folder, &["look", "extra"]);
    assert_eq!(one.json["control"]["bounds"]["y"], 80);
    let several = ask(folder, &["look", "t"]);
    assert_eq!(several.json["controls"].as_array().unwrap().len(), 2);
    let none = ask(folder, &["look", "nowhere"]);
    assert_eq!(none.code, 1);
    assert!(none.problem().contains("winstage look --all"));

    let failed = ask(folder, &["do", "click:switch", "click:nope", "key:Insert"]);
    assert_eq!(failed.code, 1);
    assert!(failed.problem().contains("click:nope, step 2 of 3"));
    assert_eq!(failed.json["not_run"], json!(["key:Insert"]));
    // What was done before it counts.
    assert_eq!(failed.json["changed"][0]["state"], json!({ "on": true }));
    close(folder);
    let gone = ask(folder, &["look"]);
    assert_eq!(gone.code, 2);
    assert!(gone.problem().contains("was closed") && gone.problem().contains("winstage open"));
    assert_eq!(ask(folder, &["close"]).code, 2);
}

/// What an agent reads without --json.
fn text(folder: &Path) {
    let app = app(folder, "text");
    let said = |args: &[&str]| {
        let output = command(folder).args(args).output().unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let opened = said(&["open", app.to_str().unwrap(), "--app", "probed", "stay"]);
    let mut lines: Vec<_> = opened.lines().collect();
    assert_eq!(lines.len(), 4, "{opened}");
    let session = lines.remove(0);
    assert_eq!(session, format!("session text-{}", std::process::id()));
    assert_eq!(lines[0], "window \"Test app\" 320x200");
    assert_eq!(lines[1], "switch button \"Switch <b>on</b>\"");
    assert!(Path::new(lines[2].strip_prefix("picture ").unwrap()).is_file());
    let done = said(&["do", "click:switch"]);
    assert!(
        done.starts_with("~ switch button \"Switch <b>on</b>\" on:true\npicture "),
        "{done}"
    );
    assert!(done.ends_with(".png (changed: 20,20 120x40)\n"), "{done}");
    assert_eq!(said(&["do", "key:Nothing"]), "nothing changed\n");
    assert_eq!(
        said(&["close"]),
        format!("closed text-{}\n", std::process::id())
    );
}

/// The answer comes when nothing moves any more, not in the middle.
fn waits_for_an_animation(folder: &Path) {
    let app = app(folder, "animation");
    let opened = open(folder, &app, &["probed", "stay", "opening"]);
    let state = &opened.json["controls"][0]["state"];
    assert_eq!(state["shade"], 20, "{}", opened.json);
    open(folder, &app, &["probed", "stay"]);
    let done = ask(folder, &["do", "key:Animate"]);
    let state = &done.json["changed"][0]["state"];
    assert_eq!(state["shade"], 20, "{}", done.json);
    close(folder);
}

fn app_that_ends(folder: &Path) {
    let app = app(folder, "ends");
    open(folder, &app, &["probed", "stay"]);
    let quit = ask(folder, &["do", "key:Quit"]);
    assert_eq!(
        (quit.code, &quit.json["exit_code"]),
        (0, &0.into()),
        "{}",
        quit.json
    );
    let late = ask(folder, &["look"]);
    assert_eq!(late.code, 2);
    assert!(late.problem().contains("exit code 0"), "{}", late.problem());
    // That is a normal end, with and without its name.
    let name = format!("ends-{}", std::process::id());
    for args in [&["close"][..], &["close", &name]] {
        let end = ask(folder, args);
        assert_eq!(end.code, 0, "{}", end.json);
        let ended = json!([{ "session": name, "exit_code": 0 }]);
        assert_eq!(end.json["ended"], ended, "{}", end.json);
        assert_eq!(end.json.get("closed"), None);
    }

    open(folder, &app, &["probed", "stay"]);
    let crash = ask(folder, &["do", "key:Crash", "wait:1"]);
    assert_eq!(crash.code, 1);
    assert!(
        crash.problem().contains("access violation"),
        "{}",
        crash.problem()
    );
    assert!(crash.problem().contains("key:Crash"));
    assert_eq!(
        crash.json["app_output_end"],
        json!(["ready", "about to crash"])
    );
    let late = ask(folder, &["do", "wait:1"]);
    assert!(
        late.problem().contains("about to crash"),
        "{}",
        late.problem()
    );
    assert!(late.problem().contains("Open it again: winstage open"));
    // A crash stays a problem.
    let end = ask(folder, &["close"]);
    assert_eq!(end.code, 1, "{}", end.json);
    assert!(
        end.problem().contains("access violation"),
        "{}",
        end.problem()
    );

    // One that only hides its window is still there.
    open(folder, &app, &["probed", "stay"]);
    let hidden = ask(folder, &["do", "key:Hide"]);
    assert_eq!(hidden.code, 0, "{}", hidden.json);
    assert_eq!(host_and_app(folder).len(), 1);
    close(folder);

    // By itself, between two commands.
    open(folder, &app, &["probed", "stay"]);
    let soon = ask(folder, &["do", "key:QuitSoon"]);
    assert_eq!(soon.code, 0, "{}", soon.json);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(host_and_app(folder), Vec::<String>::new());
    let late = ask(folder, &["look"]);
    assert_eq!(late.code, 2);
    assert!(late.problem().contains("exit code 5"), "{}", late.problem());
}

fn app_that_hangs(folder: &Path) {
    let app = app(folder, "hangs");
    open(folder, &app, &["probed", "stay"]);
    let start = Instant::now();
    let hung = ask(folder, &["do", "key:Hang"]);
    assert_eq!(hung.code, 1);
    assert!(
        hung.json["problems"][0].as_str().unwrap().contains("hangs"),
        "{}",
        hung.json
    );
    assert!(
        start.elapsed() < Duration::from_secs(40),
        "{:?}",
        start.elapsed()
    );
    // Ending it needs no word from the app, and nobody has to wait for it.
    let start = Instant::now();
    close(folder);
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// The process of the host that has this session's pipe.
fn host_of(session: &str) -> (u32, File) {
    let folder = Path::new(r"\\.\pipe\");
    let name = fs::read_dir(folder)
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .find(|name| name.starts_with("winstage-S-") && name.ends_with(&format!("-{session}")))
        .unwrap();
    // As the command does: the next place is free only a moment after the last.
    const PIPE_BUSY: i32 = 231;
    let path = folder.join(name);
    let start = Instant::now();
    let pipe = loop {
        match File::options().read(true).write(true).open(&path) {
            Err(error)
                if error.raw_os_error() == Some(PIPE_BUSY)
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            opened => break opened.unwrap(),
        }
    };
    let mut id = 0;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{Foundation::HANDLE, System::Pipes::GetNamedPipeServerProcessId};
    unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut id).unwrap() };
    (id, pipe)
}

/// The kinds that say so print their process and desktop.
pub fn first_line(folder: &Path, session: &str) -> String {
    let output = folder.join("winstage").join(session).join("app-output.txt");
    let text = fs::read_to_string(output).unwrap();
    text.lines().next().unwrap().into()
}

fn killed_host(folder: &Path) {
    let opened = open(folder, &app(folder, "killed"), &["told", "stay"]);
    let session = opened.json["session"].as_str().unwrap();
    let (host, pipe) = host_of(session);
    drop(pipe);
    let killed = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &host.to_string()])
        .output()
        .unwrap();
    assert!(killed.status.success());
    assert_gone(&first_line(folder, session));
    let late = ask(folder, &["look"]);
    assert_eq!(late.code, 2);
    assert!(
        late.problem().contains("ended from outside"),
        "{}",
        late.problem()
    );
    // The name is free again.
    let again = open(folder, &app(folder, "killed"), &["told", "stay"]);
    assert_eq!((again.code, &again.json["session"]), (0, &session.into()));
    let line = first_line(folder, session);
    close(folder);
    assert_gone(&line);
}

/// With the library, `send` asks the app itself where the focus is.
fn tab_in_a_form(folder: &Path) {
    let opened = open(folder, &app(folder, "form"), &["form"]);
    assert_eq!(opened.code, 0, "{}", opened.json);
    let steps = ["focus:first", "type:Ada", "key:Tab", "type:Lovelace"];
    let checks = ["value:first=Ada", "value:last=Lovelace"];
    let done = ask(folder, &[&["do"], &steps[..], &checks[..]].concat());
    assert_eq!(done.code, 0, "{}", done.json);
    close(folder);
}

fn two_commands_at_once(folder: &Path) {
    open(folder, &app(folder, "two"), &["probed", "stay"]);
    let steps = ["key:Insert", "wait:50", "key:Insert", "wait:50"];
    let answers: Vec<_> = std::thread::scope(|scope| {
        let work = || ask(folder, &[&["do"], &steps[..]].concat());
        let running: Vec<_> = (0..6).map(|_| scope.spawn(work)).collect();
        running.into_iter().map(|one| one.join().unwrap()).collect()
    });
    // Mixed up, one would see what another did halfway.
    for one in answers {
        assert_eq!(one.code, 0, "{}", one.json);
        assert_eq!(one.json["nothing_changed"], true, "{}", one.json);
    }
    close(folder);
}

fn second_open(folder: &Path) {
    let app = app(folder, "second");
    let first = open(folder, &app, &["told", "stay"]);
    let session = first.json["session"].as_str().unwrap();
    let line = first_line(folder, session);
    // While it is open, its file cannot be written.
    assert!(File::options().write(true).open(&app).is_err());
    let second = open(folder, &app, &["told", "stay"]);
    assert_eq!(second.json["replaced"], true);
    assert_eq!(second.json["session"], session);
    assert_gone(&line);
    // Another file with the same name is another app.
    let other = folder.join("other");
    fs::create_dir(&other).unwrap();
    let copy = other.join(app.file_name().unwrap());
    fs::copy(&app, &copy).unwrap();
    let third = open(folder, &copy, &["probed", "stay"]);
    assert_eq!(third.json["session"], format!("{session}-2"));
    let unclear = ask(folder, &["look"]);
    assert_eq!(unclear.code, 2);
    assert!(unclear.problem().contains("several") && unclear.problem().contains("-s NAME"));
    let named = ask(folder, &["look", "-s", session]);
    assert_eq!(named.code, 0, "{}", named.json);
    let both = ask(folder, &["close", session, &format!("{session}-2")]);
    assert_eq!(both.json["closed"].as_array().unwrap().len(), 2);
    // As soon as close returns, a build can write the files.
    for app in [&app, &copy] {
        File::options().write(true).open(app).unwrap();
    }
}

fn name_of_another_app(folder: &Path) {
    let open = |app: &Path| {
        let mut open = command(folder);
        open.args(["open", "--json", "-s", "mine"]).arg(app);
        answer(open.args(["--app", "probed", "stay"]))
    };
    let [first, other] = ["first", "other"].map(|name| app(folder, name));
    assert_eq!(open(&first).code, 0);
    let refused = open(&other);
    assert_eq!(refused.code, 2, "{}", refused.json);
    assert!(refused.problem().contains("runs another app"));
    // It is still there, and its own app may take its place.
    assert_eq!(ask(folder, &["look", "-s", "mine"]).code, 0);
    assert_eq!(open(&first).json["replaced"], true);
    close(folder);
}

/// That is no crash of the app.
fn closed_in_a_step(folder: &Path) {
    open(folder, &app(folder, "middle"), &["probed", "stay"]);
    std::thread::scope(|scope| {
        let long = scope.spawn(|| ask(folder, &["do", "wait:25000"]));
        std::thread::sleep(Duration::from_millis(700));
        let end = ask(folder, &["close"]);
        assert_eq!(end.code, 0, "{}", end.json);
        assert_eq!(end.json.get("ended"), None, "{}", end.json);
        let long = long.join().unwrap();
        assert_ne!(long.code, 0);
        assert!(long.problem().contains("was closed"), "{}", long.json);
    });
    let late = ask(folder, &["look"]);
    assert!(late.problem().contains("was closed"), "{}", late.problem());
}

/// Its steps are not done behind the back of the others.
fn command_that_left(folder: &Path) {
    let opened = open(folder, &app(folder, "left"), &["probed", "stay"]);
    let session = opened.json["session"].as_str().unwrap();
    std::thread::scope(|scope| {
        let long = scope.spawn(|| ask(folder, &["do", "wait:2500"]));
        std::thread::sleep(Duration::from_millis(700));
        let mut left = host_of(session).1;
        left.write_all(b"{\"v\":1,\"do\":\"steps\",\"steps\":[\"click:switch\"]}\n")
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        drop(left);
        assert_eq!(long.join().unwrap().code, 0);
    });
    let after = ask(folder, &["look", "switch"]);
    let state = &after.json["control"]["state"];
    assert_eq!(state["on"], false, "{}", after.json);
    close(folder);
}

fn opens_at_once(folder: &Path) {
    let app = app(folder, "race");
    let codes: Vec<_> = std::thread::scope(|scope| {
        let open = || open(folder, &app, &["probed", "stay"]).code;
        let running: Vec<_> = (0..4).map(|_| scope.spawn(open)).collect();
        running.into_iter().map(|one| one.join().unwrap()).collect()
    });
    // Each took the place of the one before. One is left.
    assert!(codes.contains(&0), "{codes:?}");
    assert_eq!(host_and_app(folder).len(), 1);
    close(folder);
}

fn app_that_cannot_open(folder: &Path) {
    fs::write(folder.join("no-app.exe"), "text").unwrap();
    let refused = open(folder, &folder.join("no-app.exe"), &[]);
    assert_eq!(refused.code, 2, "{}", refused.json);
    assert!(refused.problem().contains("not an app this PC can run"));
    let broken = open(folder, &app(folder, "broken"), &["broken"]);
    assert_eq!(broken.code, 1);
    assert!(broken.problem().contains("exit code 3"), "{}", broken.json);
    assert_eq!(
        broken.json["app_output_end"][0],
        "cannot find settings.toml"
    );
    let app = app(folder, "blind");
    let blind = answer(
        command(folder)
            .args(["open", "--json", "--wait", "0.5"])
            .arg(app)
            .args(["--app", "sleep"]),
    );
    assert_eq!(blind.code, 1);
    assert!(blind.problem().contains("no window"), "{}", blind.json);
    close(folder);
}

fn is_idle(folder: &Path) {
    let opened = answer(
        command(folder)
            // Two seconds.
            .args(["open", "--json", "--idle", "0.034"])
            .arg(app(folder, "idle"))
            .args(["--app", "told", "stay"]),
    );
    let line = first_line(folder, opened.json["session"].as_str().unwrap());
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!(ask(folder, &["look"]).code, 0, "a used session stays");
    }
    std::thread::sleep(Duration::from_millis(2500));
    assert_gone(&line);
    let late = ask(folder, &["look"]);
    assert!(
        late.problem().contains("was not used"),
        "{}",
        late.problem()
    );
}

/// Some connect and say nothing, some say nonsense, some do not wait.
fn many_at_the_pipe(folder: &Path) {
    let opened = open(folder, &app(folder, "many"), &["probed", "stay"]);
    let session = opened.json["session"].as_str().unwrap();
    let mut silent = Vec::new();
    for _ in 0..40 {
        // One place at a time is free, and the next follows at once.
        silent.push(host_of(session).1);
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut nonsense = host_of(session).1;
    nonsense.write_all(b"{]\n").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let mut gone = host_of(session).1;
    gone.write_all(b"{\"v\":1,\"do\":\"look\"}\n").unwrap();
    drop(gone);
    std::thread::sleep(Duration::from_millis(20));
    let mut newer = host_of(session).1;
    newer.write_all(b"{\"v\":99,\"do\":\"look\"}\n").unwrap();
    let mut line = String::new();
    BufReader::new(&newer).read_line(&mut line).unwrap();
    let answer: Value = serde_json::from_str(&line).unwrap();
    assert!(
        answer["problems"][0]
            .as_str()
            .unwrap()
            .contains("another version")
    );
    drop(newer);
    assert_eq!(ask(folder, &["do", "click:switch"]).code, 0);
    let start = Instant::now();
    close(folder);
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// Whoever reads the output of open must not wait until the session ends.
fn output_is_let_go(folder: &Path) {
    let start = Instant::now();
    let mut child = command(folder)
        .args(["open"])
        .arg(app(folder, "output"))
        .args(["--app", "probed", "stay"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::copy(child.stdout.as_mut().unwrap(), &mut std::io::sink()).unwrap();
    std::io::copy(child.stderr.as_mut().unwrap(), &mut std::io::sink()).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(start.elapsed() < Duration::from_secs(15));
    // Nor does it keep the folder it was opened from.
    let moved = folder.with_extension("moved");
    ask(folder, &["look"]);
    drop(child);
    close(folder);
    fs::rename(folder, &moved).unwrap();
    fs::rename(moved, folder).unwrap();
}

/// Another agent's app is not used by accident.
fn of_another_folder(folder: &Path) {
    let [mine, theirs] = ["mine", "theirs"].map(|name| folder.join(name));
    for folder in [&mine, &theirs] {
        fs::create_dir(folder).unwrap();
    }
    let opened = open(&theirs, &app(folder, "theirs"), &["probed", "stay"]);
    let session = opened.json["session"].as_str().unwrap();
    let refused = ask(&mine, &["do", "click:switch"]);
    assert_eq!(refused.code, 2);
    assert!(refused.problem().contains(session), "{}", refused.problem());
    assert_eq!(ask(&mine, &["look", "-s", session]).code, 0);
    assert_eq!(ask(folder, &["look"]).code, 0, "from the folder above");
    close(&theirs);
}

/// It has the library in it but does not use it: the way from outside serves.
fn app_without_the_library(folder: &Path) {
    let opened = open(folder, &app(folder, "outside"), &["native"]);
    assert_eq!(opened.code, 0, "{}", opened.json);
    let press = ask(folder, &["do", "click:Press me"]);
    assert_eq!(press.code, 0, "{}", press.json);
    assert!(press.json.to_string().contains("Pressed"), "{}", press.json);
    let quit = ask(folder, &["do", "click:Quit"]);
    assert_eq!(
        (quit.code, &quit.json["exit_code"]),
        (0, &0.into()),
        "{}",
        quit.json
    );
}

/// The size in the head of a PNG file.
fn size_of(picture: &Path) -> [u32; 2] {
    let bytes = fs::read(picture).unwrap();
    [16, 20].map(|at| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()))
}

fn dialog_in_front(folder: &Path) {
    let opened = open(folder, &app(folder, "dialog"), &["native"]);
    // With one window there is nothing to tell apart.
    assert_eq!(opened.json.get("picture_shows"), None, "{}", opened.json);

    let asked = ask(folder, &["do", "click:Ask"]);
    assert_eq!(asked.code, 0, "{}", asked.json);
    let both = json!(["Native", "Confirm"]);
    assert_eq!(asked.json["picture_shows"], both, "{}", asked.json);
    assert_eq!(asked.json.get("not_in_picture"), None, "{}", asked.json);
    let windows = &asked.json["windows"];
    assert_eq!(windows[0]["blocked_by"], "Confirm", "{windows}");
    assert_eq!(windows[1].get("blocked_by"), None, "{windows}");
    // Both at their places: as large as what the two take up together.
    let side = |at: &str, length: &str| {
        let edges = [0, 1].map(|window| {
            let bounds = &windows[window]["bounds"];
            let start = bounds[at].as_i64().unwrap();
            [start, start + bounds[length].as_i64().unwrap()]
        });
        (edges[0][1].max(edges[1][1]) - edges[0][0].min(edges[1][0])) as u32
    };
    let together = [side("x", "width"), side("y", "height")];
    assert_eq!(size_of(&asked.path("picture")), together, "{windows}");

    let named = ask(folder, &["do", "picture:asked"]);
    let picture = &named.json["pictures"][0];
    assert_eq!(picture["shows"], both, "{}", named.json);
    let picture = Path::new(picture["picture"].as_str().unwrap());
    assert_eq!(size_of(picture), together);

    // Behind the dialog nothing can be used, but all can be read.
    let behind = ask(folder, &["do", "click:Press me", "text:Pressed"]);
    assert_eq!(behind.code, 1, "{}", behind.json);
    let problem = behind.problem();
    let blocked = "it is in the window \"Native\", which is blocked while \"Confirm\" is open";
    assert!(problem.contains(blocked), "{problem}");
    let resize = ask(folder, &["do", "resize:400x300"]);
    assert!(resize.problem().contains("Confirm"), "{}", resize.json);
    let read = ["expect", "text:Waiting", "enabled:press-me", "focused:OK"];
    let read = ask(folder, &read);
    assert_eq!(read.code, 0, "{}", read.json);
    let elsewhere = ask(folder, &["expect", "focused:press-me"]);
    assert!(elsewhere.problem().contains("ok"), "{}", elsewhere.json);

    // A kept picture is of the main window, and says so.
    let kept = ask(folder, &["keep", "native"]);
    assert_eq!(kept.code, 0, "{}", kept.json);
    let notes = kept.json["notes"].to_string();
    assert!(notes.contains("only the main window"), "{notes}");
    let main = &windows[0]["bounds"];
    let main = ["width", "height"].map(|side| main[side].as_u64().unwrap() as u32);
    assert_eq!(size_of(&kept.path("kept")), main);
    let same = ask(folder, &["expect", "same:native"]);
    assert_eq!(same.code, 0, "{}", same.json);

    let answered = ask(folder, &["do", "click:OK"]);
    assert_eq!(answered.code, 0, "{}", answered.json);
    assert_eq!(answered.json["windows"][0].get("blocked_by"), None);
    assert_eq!(answered.json.get("picture_shows"), None);
    let press = ask(folder, &["do", "click:Press me", "text:Pressed"]);
    assert_eq!(press.code, 0, "{}", press.json);
    close(folder);
}

fn hangs_without_the_library(folder: &Path) {
    open(folder, &app(folder, "stuck"), &["native"]);
    let start = Instant::now();
    let hung = ask(folder, &["do", "click:Hang", "text:Pressed"]);
    let took = start.elapsed();
    println!(
        "hung app without the library: told after {took:.1?}: {}",
        hung.json
    );
    assert_ne!(hung.code, 0, "{}", hung.json);
    let told = hung.json["problems"].to_string();
    assert!(told.contains("answer") || told.contains("hangs"), "{told}");
    assert!(took < Duration::from_secs(20), "{took:?}");
    let start = Instant::now();
    close(folder);
    assert!(start.elapsed() < Duration::from_secs(5));
}

fn checks(folder: &Path) {
    open(folder, &app(folder, "checks"), &["probed", "stay"]);
    // Saved a while after the step: a check waits for it.
    let done = ask(
        folder,
        &["do", "key:Save", "text:Saved: 3", "no-text:Failed"],
    );
    assert_eq!(done.code, 0, "{}", done.json);
    assert_eq!(done.json["checks"].as_array().unwrap().len(), 2);
    assert_eq!(done.json["added"][0]["id"], "status");

    // All that are wrong, what is there instead, and nothing after them.
    let start = Instant::now();
    let wrong = ask(
        folder,
        &[
            "do",
            "text:Saved: 4",
            "running",
            "checked:switch",
            "click:switch",
        ],
    );
    let time = start.elapsed();
    assert_eq!(wrong.code, 1);
    let problems = wrong.json["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 2, "{}", wrong.json);
    let first = problems[0].as_str().unwrap();
    assert!(
        first.contains("Nearest: status text \"Saved: 3 notes\""),
        "{first}"
    );
    assert_eq!(wrong.json["not_run"], json!(["click:switch"]));
    assert!(
        time > Duration::from_secs(2) && time < Duration::from_secs(8),
        "{time:?}"
    );

    let expect = ask(folder, &["expect", "window:Test app", "control:switch"]);
    assert_eq!(expect.code, 0, "{}", expect.json);
    // Only the checks, and what changed is left for the next do.
    assert_eq!(expect.json.get("nothing_changed"), None);
    close(folder);

    open(folder, &app(folder, "checks"), &["probed", "stay"]);
    let waited = ask(
        folder,
        &["do", "key:Save", "wait-for:control:status", "click:switch"],
    );
    assert_eq!(waited.code, 0, "{}", waited.json);
    close(folder);
}

fn checks_of_the_exit(folder: &Path) {
    let app = app(folder, "exit");
    open(folder, &app, &["probed", "stay"]);
    let expected = ask(folder, &["do", "key:QuitBadly", "exited:3"]);
    assert_eq!(expected.code, 0, "{}", expected.json);
    // Also later, when only the note is left.
    assert_eq!(ask(folder, &["expect", "exited:3"]).code, 0);
    let wrong = ask(folder, &["expect", "exited:0"]);
    assert_eq!(wrong.code, 1);
    assert!(
        wrong.problem().contains("exit code was 3"),
        "{}",
        wrong.problem()
    );

    open(folder, &app, &["probed", "stay"]);
    let soon = ask(folder, &["do", "key:QuitSoon", "wait-for:exited:5"]);
    assert_eq!(soon.code, 0, "{}", soon.json);

    open(folder, &app, &["probed", "stay"]);
    let ended = ask(folder, &["do", "key:Quit", "running"]);
    assert_eq!(ended.code, 1);
    assert!(ended.problem().contains("has ended"), "{}", ended.problem());
}

fn kept_pictures(folder: &Path) {
    // As in a repository, opened from a folder in it.
    fs::create_dir(folder.join(".git")).unwrap();
    let inner = folder.join("app");
    fs::create_dir(&inner).unwrap();
    open(&inner, &app(folder, "kept"), &["probed", "stay"]);
    let missing = ask(&inner, &["expect", "same:main"]);
    assert!(
        missing.problem().contains("winstage keep main"),
        "{}",
        missing.problem()
    );

    let kept = ask(&inner, &["keep", "main"]);
    assert_eq!(kept.code, 0, "{}", kept.json);
    let file = folder.join("winstage-kept").join("main.png");
    assert_eq!(kept.path("kept"), file);
    assert_eq!(ask(&inner, &["expect", "same:main"]).code, 0);

    let changed = ask(&inner, &["do", "click:switch", "same:main"]);
    assert_eq!(changed.code, 1);
    assert!(
        changed.problem().contains("20,20 120x40 at switch"),
        "{}",
        changed.problem()
    );
    let check = &changed.json["checks"][0];
    assert!(Path::new(check["picture"].as_str().unwrap()).is_file());

    let again = ask(&inner, &["keep", "main"]);
    assert!(
        again.json["notes"].to_string().contains("different"),
        "{}",
        again.json
    );
    let sized = ask(&inner, &["do", "resize:300x200", "same:main"]);
    assert!(
        sized.problem().contains("resize:320x200"),
        "{}",
        sized.problem()
    );

    // One that shows nothing is not kept, and the good one stays.
    let before = fs::read(&file).unwrap();
    let empty = ask(&inner, &["do", "key:Empty"]);
    assert_eq!(empty.code, 0, "{}", empty.json);
    let refused = ask(&inner, &["keep", "main"]);
    assert_eq!(refused.code, 1);
    assert!(
        refused.problem().contains("Not kept"),
        "{}",
        refused.problem()
    );
    assert_eq!(fs::read(&file).unwrap(), before);
    close(&inner);
}

fn looks(folder: &Path) {
    open(folder, &app(folder, "looks"), &["probed", "stay"]);
    let done = ask(folder, &["looks"]);
    assert_eq!(done.code, 0, "{}", done.json);
    assert_eq!(
        done.json["looks"],
        json!([
            "213x133 light",
            "320x200 light",
            "480x300 light",
            "213x133 dark",
            "320x200 dark",
            "480x300 dark",
        ])
    );
    assert_eq!(done.json["pictures"].as_array().unwrap().len(), 1);
    // Size and theme are as they were.
    let after = ask(folder, &["do", "key:Redraw"]);
    assert_eq!(after.json["nothing_changed"], true, "{}", after.json);
    // Steps come before each picture, and say where they failed.
    let steps = ask(
        folder,
        &["looks", "key:Insert", "text:Nowhere", "--sizes", "300x200"],
    );
    assert_eq!(steps.code, 1);
    let problems = steps.json["problems"].to_string();
    assert!(
        problems.contains("At 300x200 light: text:Nowhere failed"),
        "{problems}"
    );
    close(folder);
}

fn hints(folder: &Path) {
    let opened = open(folder, &app(folder, "hints"), &["probed", "stay"]);
    assert_eq!(opened.json.get("hints"), None, "{}", opened.json);
    assert_eq!(ask(folder, &["expect", "no-hints"]).code, 0);
    // A note, not a failure, and only once.
    let wide = ask(folder, &["do", "key:Wide"]);
    assert_eq!(wide.code, 0);
    assert!(
        wide.json["hints"][0]
            .as_str()
            .unwrap()
            .starts_with("wide is cut off")
    );
    assert_eq!(ask(folder, &["do", "click:switch"]).json.get("hints"), None);
    assert!(ask(folder, &["look"]).json["hints"].is_array());
    let asked = ask(folder, &["expect", "no-hints"]);
    assert_eq!(asked.code, 1);
    assert!(
        asked.problem().contains("wide is cut off"),
        "{}",
        asked.problem()
    );
    close(folder);
}

/// When `close` returns, the host is gone, and with it what it had open.
fn close_waits_for_the_host(folder: &Path) {
    let opened = open(folder, &app(folder, "slow-end"), &["probed", "stay"]);
    // While someone is connected, the host takes a second to end.
    let (host, silent) = host_of(opened.json["session"].as_str().unwrap());
    assert!(is_running(host));
    assert_eq!(ask(folder, &["close"]).code, 0);
    assert!(
        !is_running(host),
        "close came back before the host had ended"
    );
    drop(silent);
}

fn is_running(process: u32) -> bool {
    use windows::Win32::{
        Foundation::{CloseHandle, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    unsafe {
        OpenProcess(PROCESS_SYNCHRONIZE, false, process).is_ok_and(|handle| {
            let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
            CloseHandle(handle).unwrap();
            running
        })
    }
}

/// Its desktop outlives the command that made it, and goes with the session.
fn host_is_hidden(folder: &Path) {
    let before = host_desktops();
    let opened = open(folder, &app(folder, "hidden"), &["probed", "stay"]);
    assert_eq!(opened.code, 0, "{}", opened.json);
    let new: Vec<_> = host_desktops()
        .into_iter()
        .filter(|name| !before.contains(name))
        .collect();
    assert!(!new.is_empty(), "the host has no desktop of its own");
    assert_eq!(ask(folder, &["look"]).code, 0);
    // Started by hand, as nobody should, it ends and starts nothing.
    let output = command(folder)
        .args(["session-host", "winstage-test-nobody", "nobody"])
        .arg(folder)
        .args(["1000", "1000", "no-app.exe"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(18));
    let output = command(folder)
        .args(["run-host", "winstage-test-nobody"])
        .arg(folder)
        .arg("no-app.exe")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(18));
    close(folder);
}

/// What happens when something on the user's desktop has changed. Nothing there
/// is touched: the command is given another state to compare with, as if the
/// desktop had been different before.
fn harm(folder: &Path) {
    if !cfg!(debug_assertions) {
        println!("skipped session_harm: only a debug build of winstage can pretend a change");
        return;
    }
    let harmed = |answer: &Answer| {
        assert_eq!(answer.code, 3, "{}", answer.json);
        assert_eq!(answer.json["ok"], false);
        assert_eq!(answer.json.get("problems"), None, "{}", answer.json);
        let harm = answer.json["user_desktop"].as_str().unwrap();
        assert!(harm.contains("foreground lock timeout"), "{harm}");
    };
    let start = |finder: &str, options: &[&str], app: &Path| {
        answer(
            command(folder)
                .env("WINSTAGE_TEST_HARM", finder)
                .args(options)
                .args(["--json", "--"])
                .arg(app)
                .args(["--app", "probed", "stay"]),
        )
    };

    // The guard finds it while the app runs, and ends the app.
    let guarded = app(folder, "guarded");
    harmed(&start("guard", &["open"], &guarded));
    assert_eq!(host_and_app(folder), Vec::<String>::new());
    harmed(&ask(folder, &["look"]));
    assert_ended(&guarded);

    // Only the look after the end finds it. The session is closed all the same.
    let closed = app(folder, "closed");
    let opened = start("end", &["open"], &closed);
    assert_eq!(opened.code, 0, "{}", opened.json);
    assert_eq!(ask(folder, &["do", "click:switch"]).code, 0);
    let close = ask(folder, &["close"]);
    harmed(&close);
    assert_eq!(close.json["closed"], json!([opened.json["session"]]));
    assert_eq!(host_and_app(folder), Vec::<String>::new());
    assert_ended(&closed);

    for finder in ["guard", "end"] {
        let app = app(folder, &format!("run-{finder}"));
        // The long wait is there for the guard to cut short.
        let wait = if finder == "guard" {
            "wait:20000"
        } else {
            "wait:1"
        };
        let begun = Instant::now();
        let run = start(finder, &["run", "click:switch", wait], &app);
        harmed(&run);
        assert!(begun.elapsed() < Duration::from_secs(15));
        assert!(run.path("report").is_file());
        assert_ended(&app);
    }
}

/// Windows deletes no file that a process runs from.
fn assert_ended(app: &Path) {
    let start = Instant::now();
    while let Err(cause) = fs::remove_file(app) {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{} still runs: {cause}",
            app.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn host_desktops() -> Vec<String> {
    use windows::{
        Win32::{Foundation::LPARAM, System::StationsAndDesktops::*},
        core::{BOOL, PCWSTR},
    };
    unsafe extern "system" fn add(name: PCWSTR, names: LPARAM) -> BOOL {
        unsafe { (*(names.0 as *mut Vec<String>)).push(name.to_string().unwrap()) };
        true.into()
    }
    let mut names: Vec<String> = Vec::new();
    unsafe {
        let station = GetProcessWindowStation().unwrap();
        EnumDesktopsW(Some(station), Some(add), LPARAM(&raw mut names as isize)).unwrap();
    }
    names.retain(|name| name.starts_with("winstage-host-"));
    names
}
