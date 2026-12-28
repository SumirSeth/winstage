//! The process that keeps one app open. It has no window, and ends with the app.
//!
//! A command writes one line of JSON to the pipe and reads one line back:
//!
//! - `{"v":1,"do":"open"}`: how the start went
//! - `{"v":1,"do":"look","find":"save","all":false}`
//! - `{"v":1,"do":"steps","steps":["click:save","text:Saved"]}`
//! - `{"v":1,"do":"expect","steps":["text:Saved"]}`: the same, without what changed
//! - `{"v":1,"do":"keep","name":"main"}`
//! - `{"v":1,"do":"looks","steps":["click:save"],"sizes":[[640,480]]}`
//! - `{"v":1,"do":"status"}`: answered at once, whatever the app is doing
//! - `{"v":1,"do":"close"}`: the same, for every version of the protocol
//!
//! The commands wait in line for the app. `session.json` in the session's
//! folder says what it runs, and later how it ended.

use std::{
    ffi::OsString,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{Map, Value, json};
use winstage::{Control, Frame, Rect, Result, Step, hidden_desktop::Stage};

use super::{
    App, HUNG, Start, Trouble,
    changes::{self, add_list, for_answer, without_nulls},
    pipe::{self, Listener},
    view::{Picture, not_whole},
};
use crate::{
    checks::{self, Task, compare, hints, kept},
    way::{self, Shot, Trust, Window},
};

mod looks;

pub const VERSION: u32 = 1;
/// The exit code of a host that found its name taken.
pub const TAKEN: u8 = 17;
/// And of one that was started on a desktop that a person can see.
pub const NOT_HIDDEN: u8 = 18;
pub const OUTPUT: &str = "app-output.txt";
pub const NOTE: &str = "session.json";

pub struct Config {
    pub pipe: String,
    pub name: String,
    pub folder: PathBuf,
    /// Ends the session after this long without a command.
    pub idle: Duration,
    /// How long to wait for the app's first window.
    pub wait: Duration,
    /// The process that the session belongs to, and ends with.
    pub owner: Option<u32>,
    pub app: PathBuf,
    pub args: Vec<OsString>,
}

/// What the threads that talk to commands know.
struct Shared {
    name: String,
    folder: PathBuf,
    note: Mutex<Value>,
    stage: OnceLock<Arc<Stage>>,
    /// To delete at the end.
    profile: OnceLock<PathBuf>,
    /// What the app is doing, and when that counts as hung.
    busy: Mutex<Option<(String, Instant)>>,
    last: Mutex<Instant>,
    talking: AtomicUsize,
    /// A command waits to hear how the end went.
    closing: AtomicBool,
    /// Set once the app has ended: what that did to the user's desktop.
    finished: Mutex<Option<Option<String>>>,
    finish: Condvar,
}

/// A poisoned lock still holds what is needed to end well.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// The place of a request in the line. It is either done or given up, never
/// both: whoever comes first decides.
struct Turn {
    pipe: Arc<File>,
    over: AtomicBool,
}

impl Turn {
    /// For the thread that has the app. False if nobody waits for it any more.
    fn take(&self) -> bool {
        !self.over.swap(true, SeqCst) && pipe::has_data(&self.pipe).is_ok()
    }

    /// For the thread that has the command. False if it is being done already.
    fn give_up(&self) -> bool {
        !self.over.swap(true, SeqCst)
    }
}

enum Message {
    Ask(Value, Sender<Value>, Arc<Turn>),
    /// The process that was started has ended.
    Exited,
    /// The command that opened the session has gone away.
    Unwanted,
    Close,
}

pub fn main(config: Config) -> ExitCode {
    if super::desktop::require_hidden().is_err() {
        return ExitCode::from(NOT_HIDDEN);
    }
    let Ok(mut listener) = Listener::new(&config.pipe, 255) else {
        return ExitCode::from(TAKEN);
    };
    let dir = std::env::current_dir().unwrap_or_default();
    let note = json!({
        "app": config.app.to_string_lossy(),
        "args": config.args.iter().map(|arg| arg.to_string_lossy()).collect::<Vec<_>>(),
        "dir": dir.to_string_lossy(),
        "opened": now(),
    });
    let shared = Arc::new(Shared {
        name: config.name.clone(),
        folder: config.folder.clone(),
        note: Mutex::new(note),
        stage: OnceLock::new(),
        profile: OnceLock::new(),
        busy: Mutex::new(None),
        last: Mutex::new(Instant::now()),
        talking: AtomicUsize::new(0),
        closing: AtomicBool::new(false),
        finished: Mutex::new(None),
        finish: Condvar::new(),
    });
    shared.write_note();
    let (tell, messages) = channel();
    if let Some(owner) = config.owner {
        let (shared, tell) = (shared.clone(), tell.clone());
        std::thread::spawn(move || {
            while !pipe::wait_for_end(owner, Duration::from_secs(24 * 3600)) {}
            shared.close(&tell);
            shared.end(reason("closed"));
        });
    }
    // The app's desktop is for the thread that uses it.
    std::thread::spawn({
        let (shared, tell) = (shared.clone(), tell.clone());
        move || {
            let work = || keep(&config, &shared, &tell, &messages);
            if catch_unwind(AssertUnwindSafe(work)).is_err() {
                // Nobody would answer the commands any more.
                shared.end(reason("broken"));
            }
        }
    });
    loop {
        let Ok(pipe) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let (shared, tell) = (shared.clone(), tell.clone());
        shared.talking.fetch_add(1, SeqCst);
        std::thread::spawn(move || {
            let _ = talk(pipe, &shared, &tell);
            shared.talking.fetch_sub(1, SeqCst);
        });
    }
}

pub fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

impl Shared {
    fn write_note(&self) {
        let _ = fs::write(self.folder.join(NOTE), lock(&self.note).to_string());
    }

    fn set_busy(&self, what: impl Into<String>, limit: Duration) {
        *lock(&self.busy) = Some((what.into(), Instant::now() + limit));
    }

    /// Notes why the session is over, for the commands that come too late. The
    /// first reason counts, unless it is found later that something reached the
    /// user's desktop.
    fn set_ended(&self, mut why: Map<String, Value>) {
        why.insert("at".into(), now().into());
        let mut note = lock(&self.note);
        if replaces(&note["ended"], &why) {
            note["ended"] = why.into();
            drop(note);
            self.write_note();
        }
    }

    fn wait_finished(&self, limit: Duration) -> Option<Option<String>> {
        let finished = lock(&self.finished);
        let waited = self
            .finish
            .wait_timeout_while(finished, limit, |finished| finished.is_none());
        let (finished, _) = waited.unwrap_or_else(|poison| poison.into_inner());
        finished.clone()
    }

    /// For the thread that has the app: ends that first, and looks at what it
    /// left on the user's desktop.
    fn conclude(&self, app: &mut App, why: Map<String, Value>) -> ! {
        let harm = app.finish();
        let why = harm.as_deref().map_or(why, harmed);
        *lock(&self.finished) = Some(harm);
        self.finish.notify_all();
        while self.closing.load(SeqCst) {
            // The command's thread answers, and ends the process.
            std::thread::sleep(Duration::from_millis(50));
        }
        self.end(why)
    }

    /// Ends the app, whatever it is doing, and notes how that went. The caller
    /// then ends this process.
    fn close(&self, tell: &Sender<Message>) -> Option<String> {
        self.closing.store(true, SeqCst);
        let _ = tell.send(Message::Close);
        let mut finished = self.wait_finished(Duration::from_secs(1));
        if finished.is_none() {
            // In the middle of a long step, or the app hangs. This ends both.
            // Noted first, or the end of the app would be taken for a crash.
            self.set_ended(reason("closed"));
            if let Some(stage) = self.stage.get() {
                let _ = stage.end();
            }
            finished = self.wait_finished(Duration::from_secs(8));
        }
        let harm = finished.unwrap_or_else(|| {
            Some("winstage ended the app, but could not look whether something on your desktop has changed".into())
        });
        self.set_ended(harm.as_deref().map_or_else(|| reason("closed"), harmed));
        harm
    }

    /// Ends the app and this process.
    fn end(&self, why: Map<String, Value>) -> ! {
        self.set_ended(why);
        if let Some(stage) = self.stage.get() {
            let _ = stage.end();
        }
        if let Some(profile) = self.profile.get() {
            super::remove(profile);
        }
        // Let the other threads finish writing.
        let start = Instant::now();
        while self.talking.load(SeqCst) > 0 && start.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::process::exit(0)
    }
}

/// Answers one command.
fn talk(pipe: File, shared: &Shared, tell: &Sender<Message>) -> Result<()> {
    let pipe = Arc::new(pipe);
    let mut line = String::new();
    BufReader::new(Read::take(&*pipe, 1 << 20)).read_line(&mut line)?;
    let request: Value = serde_json::from_str(&line)?;
    let what = request["do"].as_str().unwrap_or_default();
    let answer = match what {
        "close" => match shared.close(tell) {
            Some(harm) => json!({ "ok": false, "user_desktop": harm }),
            None => json!({ "ok": true }),
        },
        _ if request["v"] != VERSION => json!({
            "ok": false,
            "problems": [format!(
                "{} was opened by another version of winstage, {}. Close it, and open it again: winstage close {}",
                shared.name, env!("CARGO_PKG_VERSION"), shared.name
            )],
        }),
        "status" => {
            let mut status = lock(&shared.note).clone();
            status["idle"] = lock(&shared.last).elapsed().as_secs().into();
            status["busy"] = json!(lock(&shared.busy).as_ref().map(|(what, _)| what));
            status
        }
        _ => {
            let (reply, replies) = channel();
            let turn = Arc::new(Turn {
                pipe: pipe.clone(),
                over: AtomicBool::new(false),
            });
            tell.send(Message::Ask(request.clone(), reply, turn.clone()))?;
            wait_for_app(shared, &replies, &turn)?
        }
    };
    let written = writeln!(&*pipe, "{answer}").and_then(|()| {
        // Until the command has read it.
        pipe.sync_all()
    });
    if what == "close" {
        shared.talking.fetch_sub(1, SeqCst);
        shared.end(reason("closed"));
    }
    if what == "open" && written.is_err() {
        tell.send(Message::Unwanted)?;
    }
    Ok(())
}

fn replaces(known: &Value, why: &Map<String, Value>) -> bool {
    known.is_null() || why["why"] == "user_desktop" && known["why"] != "user_desktop"
}

fn harmed(harm: &str) -> Map<String, Value> {
    let mut why = reason("user_desktop");
    why.insert("message".into(), harm.into());
    why
}

fn reason(why: &str) -> Map<String, Value> {
    [("why".to_string(), json!(why))].into_iter().collect()
}

fn wait_for_app(shared: &Shared, replies: &Receiver<Value>, turn: &Turn) -> Result<Value> {
    loop {
        let limit = lock(&shared.busy).clone();
        let wait = limit
            .as_ref()
            .map_or(Duration::from_millis(100), |(_, end)| {
                end.saturating_duration_since(Instant::now())
            });
        match replies.recv_timeout(wait.max(Duration::from_millis(1))) {
            Ok(answer) => return Ok(answer),
            Err(RecvTimeoutError::Disconnected) => return Err("the session is over".into()),
            Err(RecvTimeoutError::Timeout) => {}
        }
        if lock(&shared.finished).is_some() {
            // It came too late. An answer from before the end may just be there.
            return replies.try_recv().map_err(|_| "the session is over".into());
        }
        let busy = lock(&shared.busy).clone();
        if let Some((what, end)) = busy
            && end <= Instant::now()
        {
            let dropped = match turn.give_up() {
                true => "Nothing of this command was done. ",
                false => "",
            };
            return Ok(json!({
                "session": shared.name,
                "ok": false,
                "problems": [format!("The app hangs at {what}. {dropped}End it: winstage close {}", shared.name)],
            }));
        }
    }
}

/// The life of the app, on the thread that is on its desktop.
fn keep(config: &Config, shared: &Shared, tell: &Sender<Message>, messages: &Receiver<Message>) {
    shared.set_busy("its start", config.wait + HUNG);
    let mut host = match Host::open(config, shared) {
        Ok(host) => host,
        Err(cause) => {
            let mut answer = problem(cause.to_string());
            answer.insert("could_not_run".into(), true.into());
            tell_opener(messages, answer);
            shared.end(reason("failed"));
        }
    };
    std::thread::spawn({
        let (stage, tell) = (host.app.stage(), tell.clone());
        move || {
            while stage.wait(Duration::MAX).is_ok_and(|code| code.is_none()) {}
            let _ = tell.send(Message::Exited);
        }
    });
    let mut opened = Some(host.first_look());
    let mut first_process_ended = false;
    loop {
        *lock(&shared.busy) = None;
        *lock(&shared.last) = Instant::now();
        if let Some(over) = &host.over {
            let over = over.clone();
            shared.set_ended(over.clone());
            if let Some(answer) = opened {
                tell_opener(messages, answer);
            }
            // Other commands find the pipe closed, and read the note.
            shared.conclude(&mut host.app, over);
        }
        let idle = Instant::now();
        let message = loop {
            // Another process of the app keeps it open. It has to be looked after.
            let wait = if first_process_ended {
                config.idle.min(Duration::from_millis(500))
            } else {
                config.idle
            };
            match messages.recv_timeout(wait) {
                Ok(Message::Exited) => first_process_ended = true,
                Ok(message) => break message,
                Err(_) if idle.elapsed() >= config.idle => {
                    shared.conclude(&mut host.app, reason("idle"));
                }
                Err(_) => {}
            }
            if first_process_ended && let Some(trouble) = host.app.ended(false) {
                host.has_ended(trouble, &mut Map::new());
                break Message::Exited;
            }
        };
        match message {
            // Its command is gone, or was told that nothing will come of it. The
            // one that opened the session is seen to elsewhere.
            Message::Ask(request, _, turn) if !turn.take() && request["do"] != "open" => {}
            Message::Ask(request, reply, _) => {
                shared.set_busy("a look at it", HUNG);
                let answer = match request["do"].as_str() {
                    Some("open") => opened.take().unwrap_or_else(|| host.look(&Value::Null)),
                    Some("look") => host.look(&request),
                    Some(what @ ("steps" | "expect")) => host.steps(&request, what == "expect"),
                    Some("keep") => host.keep(&request),
                    Some("looks") => host.many_looks(&request),
                    _ => problem("unknown request"),
                };
                // The app did not end by itself then.
                let answer = match lock(&shared.note)["ended"]["why"] == "closed" {
                    true => problem(format!("{} was closed in the middle of this", shared.name)),
                    false => answer,
                };
                let _ = reply.send(answer.into());
            }
            Message::Unwanted | Message::Close => {
                shared.conclude(&mut host.app, reason("closed"));
            }
            Message::Exited => {}
        }
    }
}

/// The command that opened the session is waiting, or will be in a moment.
fn tell_opener(messages: &Receiver<Message>, answer: Map<String, Value>) {
    while let Ok(message) = messages.recv_timeout(Duration::from_secs(10)) {
        if let Message::Ask(request, reply, _) = message
            && request["do"] == "open"
        {
            let _ = reply.send(answer.into());
            return;
        }
    }
}

fn problem(problem: impl Into<String>) -> Map<String, Value> {
    let mut answer = Map::new();
    fail(&mut answer, problem);
    answer
}

fn fail(answer: &mut Map<String, Value>, problem: impl Into<String>) {
    answer.insert("ok".into(), false.into());
    let problems = answer.entry("problems").or_insert_with(|| json!([]));
    if let Some(problems) = problems.as_array_mut() {
        problems.push(json!(problem.into()));
    }
}

struct Host<'a> {
    shared: &'a Shared,
    app: App,
    ready: Option<Trouble>,
    /// Nothing happened since it came to rest.
    rested: bool,
    /// What the commands were told last.
    controls: Vec<Value>,
    /// Some were not read.
    cut: bool,
    windows: Vec<Window>,
    frame: Option<Frame>,
    /// Where the last frame was saved, and the number for the next.
    picture: Option<PathBuf>,
    number: u32,
    /// Where kept pictures are.
    kept: PathBuf,
    /// The hints that the last command saw.
    hints: Vec<String>,
    /// How the app ended.
    over: Option<Map<String, Value>>,
}

/// How far a row of tasks got.
#[derive(Default)]
struct Done {
    /// The last one done, or the one that ended the app.
    place: usize,
    /// The first that was not done.
    next: usize,
    /// Why the last one failed, unless a check has told that already.
    trouble: Option<Trouble>,
    exited: Option<u32>,
}

pub fn tasks(request: &Value) -> Result<Vec<Task>> {
    let steps = request["steps"].as_array().into_iter().flatten();
    steps
        .map(|step| step.as_str().unwrap_or_default().parse())
        .collect()
}

impl<'a> Host<'a> {
    fn open(config: &Config, shared: &'a Shared) -> Result<Self> {
        let output = File::create(config.folder.join(OUTPUT))?;
        let mut app = App::start(&Start {
            app: &config.app,
            args: &config.args,
            output: &output,
            recording: None,
        })?;
        let _ = shared.stage.set(app.stage());
        if let Some(profile) = app.profile() {
            let _ = shared.profile.set(profile.into());
        }
        let kept = kept::folder(&std::env::current_dir()?);
        // Or this process would keep the folder from being deleted.
        let _ = std::env::set_current_dir(std::env::temp_dir());
        let ready = match app.wait_until_ready(config.wait) {
            Ok(true) => None,
            Ok(false) => Some(Trouble::Failed(format!(
                "The app has shown no window for {} s. It still runs. Look again: winstage look. End it: winstage close",
                config.wait.as_secs()
            ))),
            Err(trouble) => Some(trouble),
        };
        // Later pictures never take the place of one that someone may still compare.
        let number = fs::read_dir(&config.folder)?
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                path.file_stem()?.to_str()?.parse::<u32>().ok()
            })
            .max()
            .unwrap_or(0);
        Ok(Self {
            shared,
            app,
            ready,
            rested: true,
            controls: Vec::new(),
            cut: false,
            windows: Vec::new(),
            frame: None,
            picture: None,
            number,
            kept,
            hints: Vec::new(),
            over: None,
        })
    }

    fn answer(&self) -> Map<String, Value> {
        let mut answer = Map::new();
        answer.insert("session".into(), json!(self.shared.name));
        answer.insert("ok".into(), true.into());
        answer
    }

    fn first_look(&mut self) -> Map<String, Value> {
        if let Some(trouble) = self.ready.take() {
            let mut answer = self.answer();
            self.explain(trouble, "before it showed a window", &mut answer);
            return answer;
        }
        self.look(&Value::Null)
    }

    /// Says what went wrong, and notes it if the app has ended.
    fn explain(&mut self, trouble: Trouble, when: &str, answer: &mut Map<String, Value>) {
        match trouble {
            Trouble::Failed(cause) => fail(answer, cause),
            harm @ Trouble::Harm(_) => self.has_ended(harm, answer),
            Trouble::Exited(code) => {
                self.has_ended(Trouble::Exited(code), answer);
                let bad = when.starts_with("before") || code != 0;
                if bad {
                    fail(
                        answer,
                        format!(
                            "The app ended {when}, with exit code {}",
                            crate::cli::exit_code(code)
                        ),
                    );
                }
            }
        }
    }

    fn has_ended(&mut self, how: Trouble, answer: &mut Map<String, Value>) {
        let code = match how {
            Trouble::Exited(code) => code,
            Trouble::Failed(_) => return,
            Trouble::Harm(harm) => {
                self.over = Some(harmed(&harm));
                answer.insert("ok".into(), false.into());
                answer.insert("user_desktop".into(), harm.into());
                return;
            }
        };
        let mut over = reason("exited");
        over.insert("exit_code".into(), code.into());
        let output = self.shared.folder.join(OUTPUT);
        let lines = last_lines(&output).unwrap_or_default();
        if code != 0 && !lines.is_empty() {
            over.insert("app_output".into(), json!(output.to_string_lossy()));
            over.insert("app_output_end".into(), json!(lines));
        }
        answer.extend(over.clone());
        self.over = Some(over);
    }

    fn look(&mut self, request: &Value) -> Map<String, Value> {
        let mut answer = self.answer();
        let result = self.try_look(request, &mut answer);
        if let Err(trouble) = result {
            self.explain(trouble, "since the last command", &mut answer);
        }
        self.add_notes(&mut answer);
        answer
    }

    fn try_look(
        &mut self,
        request: &Value,
        answer: &mut Map<String, Value>,
    ) -> std::result::Result<(), Trouble> {
        if !std::mem::take(&mut self.rested) {
            self.app.settle()?;
        }
        self.windows = self.app.windows()?;
        let controls = self.app.controls()?;
        self.controls = controls.iter().map(Control::to_json).collect();
        self.cut = self.app.is_cut();
        if let Some(text) = request["find"].as_str() {
            let found = find(&controls, text);
            match found[..] {
                [] => {
                    fail(
                        answer,
                        format!(
                            "No control has {text:?} in its ID or name. See them all: winstage look --all"
                        ),
                    );
                    return Ok(());
                }
                [one] => {
                    let place = one.bounds;
                    let window = one.state["window"].as_i64().map(|window| window as isize);
                    answer.insert("control".into(), for_answer(one.to_json()));
                    match self.app.picture(window)? {
                        shot if !accept(&shot.trust, answer) => {}
                        Shot { frame, .. } => match cut(&frame, place) {
                            Some(part) => self.save(&part, answer),
                            None => note(answer, "It lies outside of the picture"),
                        },
                    }
                }
                _ => {
                    let found = found.iter().map(|control| for_answer(control.to_json()));
                    add_list(answer, "controls", found.collect());
                }
            }
            return Ok(());
        }
        answer.insert("windows".into(), windows_json(&self.windows));
        let all = controls;
        let controls = self.controls.iter().cloned().map(for_answer);
        if request["all"] == true {
            answer.insert("controls".into(), controls.collect());
        } else {
            add_list(answer, "controls", controls.collect());
        }
        let view = self.app.view()?;
        self.add_hints(&all, &view.main, true, answer);
        self.show(view.compose(), &all, answer);
        Ok(())
    }

    /// Adds the picture to the answer if it is new, and what is new in it.
    fn show(&mut self, picture: Picture, controls: &[Control], answer: &mut Map<String, Value>) {
        for text in &picture.notes {
            note(answer, text);
        }
        picture.tell(["picture_shows", "not_in_picture"], answer);
        let controls = picture.controls(controls);
        let Some(frame) = picture.frame else {
            return;
        };
        // A text cursor blinks by itself, so it says nothing about a step.
        let changed = self.frame.as_ref().map(|before| {
            changes::of_frames(before, &frame)
                .filter(|area| !compare::is_cursor(before, &frame, *area, &controls))
        });
        if let (Some(None), Some(path)) = (changed, &self.picture) {
            answer.insert("picture".into(), json!(path.to_string_lossy()));
            answer.insert("same_picture".into(), true.into());
            return;
        }
        if let Some(Some(area)) = changed {
            answer.insert("changed_area".into(), area.to_json());
        }
        self.save(&frame, answer);
        self.picture = answer
            .get("picture")
            .and_then(Value::as_str)
            .map(PathBuf::from);
        self.frame = Some(frame);
    }

    /// Saves a picture under the next number.
    fn save(&mut self, frame: &Frame, answer: &mut Map<String, Value>) {
        self.number += 1;
        let path = self.shared.folder.join(format!("{}.png", self.number));
        self.save_as(&path, frame, answer);
    }

    fn save_as(&self, path: &Path, frame: &Frame, answer: &mut Map<String, Value>) {
        match frame.save_png(path) {
            Ok(()) => {
                answer.insert("picture".into(), json!(path.to_string_lossy()));
            }
            Err(cause) => fail(answer, format!("Cannot save {}: {cause}", path.display())),
        }
    }

    /// Steps and checks. `quiet` leaves out what changed, for checks alone.
    fn steps(&mut self, request: &Value, quiet: bool) -> Map<String, Value> {
        let mut answer = self.answer();
        match tasks(request) {
            Ok(tasks) => {
                if quiet {
                    // One that has ended is found out below.
                    let _ = self.app.settle();
                }
                let done = self.do_tasks(&tasks, &mut answer);
                self.explain_done(done, &tasks, quiet, &mut answer);
            }
            Err(cause) => fail(&mut answer, cause.to_string()),
        }
        self.add_notes(&mut answer);
        answer
    }

    fn explain_done(
        &mut self,
        done: Done,
        tasks: &[Task],
        quiet: bool,
        answer: &mut Map<String, Value>,
    ) {
        let place = match tasks.len() {
            1 => format!("at {}", tasks[done.place]),
            count => format!(
                "at {}, step {} of {count}",
                tasks[done.place],
                done.place + 1
            ),
        };
        // After a failure, too: the steps before it did something.
        let harmed = matches!(done.trouble, Some(Trouble::Harm(_)));
        if done.exited.is_none() && !harmed && !quiet {
            self.shared.set_busy("a look at it", HUNG);
            // A picture that a step has just taken shows the end already.
            let step = |task: &&Task| matches!(task, Task::Step(_));
            let last = tasks[..done.next].iter().rev().find(step);
            let show = !matches!(last, Some(Task::Step(Step::Picture(_))));
            if let Err(trouble) = self.what_changed(show, answer) {
                self.explain(trouble, &place, answer);
            }
        }
        match (done.trouble, done.exited) {
            (Some(Trouble::Failed(cause)), _) => fail(answer, format!("Failed {place}: {cause}")),
            (Some(exited), _) => self.explain(exited, &place, answer),
            // The checks have judged that.
            (None, Some(code)) => self.has_ended(Trouble::Exited(code), answer),
            (None, None) => {}
        }
        let missing: Vec<_> = tasks[done.next..].iter().map(ToString::to_string).collect();
        if !missing.is_empty() {
            if done.exited == Some(0) && !answer.contains_key("problems") {
                fail(answer, format!("The app closed {place}, before the others"));
            }
            answer.insert("not_run".into(), json!(missing));
        }
    }

    /// Does them until one fails. Checks that fail are told in the answer.
    fn do_tasks(&mut self, tasks: &[Task], answer: &mut Map<String, Value>) -> Done {
        let mut done = Done::default();
        // Whether a check has judged that the app ended.
        let mut judged = false;
        while done.next < tasks.len() {
            let checks = checks::leading(&tasks[done.next..]);
            if checks.is_empty() {
                if done.exited.is_some() {
                    break;
                }
                let place = done.next;
                (done.place, done.next) = (place, place + 1);
                match self.do_step(&tasks[place], place, answer) {
                    Ok(()) => {}
                    Err(Trouble::Exited(code)) => done.exited = Some(code),
                    Err(trouble) => {
                        done.trouble = Some(trouble);
                        return done;
                    }
                }
                continue;
            }
            let last = done.next + checks.len();
            self.shared
                .set_busy(tasks[done.next].to_string(), checks::LONG_PATIENCE + HUNG);
            let places = checks::Places {
                kept: &self.kept,
                out: &self.shared.folder,
            };
            let running = done.exited.is_none();
            let asked = checks::ask(&mut self.app, &checks, &mut done.exited, &places);
            let verdicts = match asked {
                Ok(verdicts) => verdicts,
                Err(harm) => {
                    done.place = done.next;
                    done.trouble = Some(harm);
                    return done;
                }
            };
            judged |= done.exited.is_some();
            if running && done.exited.is_some() {
                done.place = done.next;
            }
            done.next = last;
            let named: Vec<_> = checks.iter().map(|(check, _)| *check).collect();
            if !checks::add_to(answer, &named, verdicts) {
                return done;
            }
        }
        if let Some(code) = done.exited
            && (!judged || done.next < tasks.len())
        {
            done.trouble = Some(Trouble::Exited(code));
        }
        done
    }

    fn do_step(
        &mut self,
        task: &Task,
        place: usize,
        answer: &mut Map<String, Value>,
    ) -> std::result::Result<(), Trouble> {
        let Task::Step(step) = task else {
            return Ok(());
        };
        let limit = match step {
            Step::Wait(time) => *time + HUNG,
            _ => HUNG,
        };
        self.shared.set_busy(step.to_string(), limit);
        let picture = self.app.step(step)?;
        if let (Some(shown), Step::Picture(name)) = (picture, step) {
            for text in &shown.notes {
                note(answer, text);
            }
            let path = format!("{}.png", name.display());
            let path = self.shared.folder.join(path);
            if let Some(frame) = &shown.frame {
                self.save_as(&path, frame, answer);
            }
            if let Some(path) = answer.remove("picture") {
                let mut picture = Map::new();
                picture.insert("name".into(), json!(name.to_string_lossy()));
                picture.insert("after_step".into(), place.into());
                picture.insert("picture".into(), path);
                shown.tell(["shows", "lacks"], &mut picture);
                let pictures = answer.entry("pictures").or_insert_with(|| json!([]));
                pictures
                    .as_array_mut()
                    .into_iter()
                    .for_each(|all| all.push(picture.clone().into()));
            }
        }
        Ok(())
    }

    /// Keeps what the window looks like now, for `same:NAME`.
    fn keep(&mut self, request: &Value) -> Map<String, Value> {
        let mut answer = self.answer();
        let name = request["name"].as_str().unwrap_or_default();
        if let Err(trouble) = self.try_keep(name, &mut answer) {
            self.explain(trouble, "since the last command", &mut answer);
        }
        self.add_notes(&mut answer);
        answer
    }

    fn try_keep(
        &mut self,
        name: &str,
        answer: &mut Map<String, Value>,
    ) -> std::result::Result<(), Trouble> {
        self.app.settle()?;
        let shot = self.app.picture(None)?;
        if let Some(text) = main_alone("The kept picture shows", &self.app.windows()?) {
            note(answer, text);
        }
        let one_color =
            || kept::is_one_color(&shot.frame).then_some("the picture has one colour only");
        let problem = shot.trust.why_not_whole();
        if let Some(problem) = problem.or_else(|| one_color().map(Into::into)) {
            fail(answer, format!("Not kept. {problem}"));
            return Ok(());
        }
        if self.app.is_restless() {
            note(
                answer,
                "Something in the window never stops moving, so the next picture may differ",
            );
        }
        if let Ok(old) = kept::load(&self.kept, name) {
            let controls = self.app.controls()?;
            note(
                answer,
                match compare::judge(&old, &shot.frame, &controls, None) {
                    Ok(()) => "The one kept before looked the same".into(),
                    Err(why) => format!("The one kept before was different: {why}"),
                },
            );
        }
        match kept::save(&self.kept, name, &shot.frame) {
            Ok(path) => {
                answer.insert("kept".into(), json!(path.to_string_lossy()));
            }
            Err(cause) => fail(answer, cause.to_string()),
        }
        Ok(())
    }

    fn many_looks(&mut self, request: &Value) -> Map<String, Value> {
        let mut answer = self.answer();
        let sizes = request["sizes"].as_array().into_iter().flatten();
        let sizes: Vec<_> = sizes
            .map(|size| [0, 1].map(|at| size[at].as_u64().unwrap_or(1) as u32))
            .collect();
        match tasks(request) {
            Ok(tasks) => {
                if let Err(trouble) = self.looks(&tasks, &sizes, &mut answer) {
                    self.explain(trouble, "while its looks were taken", &mut answer);
                }
            }
            Err(cause) => fail(&mut answer, cause.to_string()),
        }
        self.add_notes(&mut answer);
        answer
    }

    /// `all` of them, or those that the last command did not see.
    fn add_hints(
        &mut self,
        controls: &[Control],
        shot: &Shot,
        all: bool,
        answer: &mut Map<String, Value>,
    ) {
        let hints = hints::find(controls, &self.windows, Some(shot));
        let known = std::mem::replace(
            &mut self.hints,
            hints.iter().map(|hint| hint.key.clone()).collect(),
        );
        let new = hints
            .into_iter()
            .filter(|hint| all || !known.contains(&hint.key))
            .map(|hint| hint.text);
        hints::add_to(answer, new.collect(), hints::MOST);
    }

    fn what_changed(
        &mut self,
        show: bool,
        answer: &mut Map<String, Value>,
    ) -> std::result::Result<(), Trouble> {
        let windows = self.app.windows()?;
        let shape = |windows: &[Window]| -> Vec<_> {
            windows
                .iter()
                .map(|window| {
                    let blocked = way::blocked(windows, window.handle).is_some();
                    (window.handle, window.title.clone(), window.bounds, blocked)
                })
                .collect()
        };
        if shape(&windows) != shape(&self.windows) {
            answer.insert("windows".into(), windows_json(&windows));
        }
        self.windows = windows;
        let all = self.app.controls()?;
        let controls: Vec<_> = all.iter().map(Control::to_json).collect();
        let cut = self.app.is_cut();
        let was_cut = std::mem::replace(&mut self.cut, cut);
        let (changes, next) = changes::of_lists(&self.controls, &controls, cut);
        let unread = next.len() - controls.len();
        let unsure = was_cut && !changes.added.is_empty();
        self.controls = next;
        let quiet = changes.is_empty() && !answer.contains_key("windows");
        let mut same = quiet;
        changes.add_to(answer);
        let view = self.app.view()?;
        self.add_hints(&all, &view.main, false, answer);
        let shown = view.compose();
        let told = shown.is_whole();
        // The look at the picture also remembers it for the next time.
        let mut picture = Map::new();
        self.show(shown, &all, &mut picture);
        let as_before = picture.remove("same_picture").is_some();
        if !as_before || !told {
            same = false;
        }
        if as_before || !show {
            for name in ["picture", "picture_shows", "not_in_picture"] {
                picture.remove(name);
            }
        }
        for text in picture
            .remove("notes")
            .iter()
            .filter_map(Value::as_array)
            .flatten()
        {
            note(answer, text.as_str().unwrap_or_default());
        }
        answer.append(&mut picture);
        if unread > 0 {
            note(
                answer,
                format!(
                    "{unread} controls from before are not in the incomplete list. They may be gone or only unread"
                ),
            );
        }
        if unsure {
            note(
                answer,
                "The list was incomplete before, so what is new here may have been there already",
            );
        }
        if cut {
            // Nobody knows about the rest.
        } else if same {
            answer.insert("nothing_changed".into(), true.into());
        } else if quiet && !told {
            // The picture says nothing, so it is not claimed that all is as it was.
            answer.insert("controls_unchanged".into(), true.into());
        }
        Ok(())
    }

    fn add_notes(&mut self, answer: &mut Map<String, Value>) {
        if self.over.is_some() {
            return;
        }
        for text in self.app.notes() {
            note(answer, text);
        }
    }
}

fn note(answer: &mut Map<String, Value>, text: impl Into<String>) {
    let notes = answer.entry("notes").or_insert_with(|| json!([]));
    if let Some(notes) = notes.as_array_mut() {
        notes.push(json!(text.into()));
    }
}

/// What a picture of the main window alone leaves out, if other windows are open.
fn main_alone(what: &str, windows: &[Window]) -> Option<String> {
    let (main, others) = windows.split_first()?;
    let others: Vec<_> = others.iter().map(Window::name).collect();
    (!others.is_empty()).then(|| {
        format!(
            "{what} only the main window, {}. Not in it: {}",
            main.name(),
            others.join(", ")
        )
    })
}

/// Whether the picture can be shown. Says what is wrong with it if not all is well.
fn accept(trust: &Trust, answer: &mut Map<String, Value>) -> bool {
    if let Trust::Partial(reason) = trust {
        note(answer, not_whole(reason));
    }
    let problem = trust.problem();
    if let Some(problem) = problem {
        note(answer, problem);
    }
    problem.is_none()
}

fn windows_json(windows: &[Window]) -> Value {
    windows
        .iter()
        .map(|window| {
            let blocked = way::blocked(windows, window.handle);
            without_nulls(json!({
                "handle": window.handle,
                "title": window.title,
                "bounds": window.bounds.to_json(),
                "owner": window.owner,
                "enabled": blocked.map(|_| false),
                "blocked_by": blocked.flatten().map(Window::label),
            }))
        })
        .collect()
}

/// The control with this ID, or else those with the text in their ID or name.
fn find<'a>(controls: &'a [Control], text: &str) -> Vec<&'a Control> {
    let id = |control: &&Control| control.id == text || control.state["automation_id"] == text;
    if let Some(control) = controls.iter().find(id) {
        return vec![control];
    }
    let text = text.to_lowercase();
    let has = |part: &str| part.to_lowercase().contains(&text);
    controls
        .iter()
        .filter(|control| has(&control.id) || has(&control.name))
        .collect()
}

/// The part of a picture that shows a control, with a little around it.
fn cut(frame: &Frame, place: Rect) -> Option<Frame> {
    const AROUND: i64 = 8;
    let [width, height] = frame.size().map(i64::from);
    let left = (i64::from(place.x) - AROUND).clamp(0, width);
    let top = (i64::from(place.y) - AROUND).clamp(0, height);
    let right = (i64::from(place.x) + i64::from(place.width) + AROUND).clamp(0, width);
    let bottom = (i64::from(place.y) + i64::from(place.height) + AROUND).clamp(0, height);
    let shown = right - AROUND > left && bottom - AROUND > top;
    if !shown {
        return None;
    }
    let mut part = Vec::new();
    for y in top..bottom {
        let row = (y * width) as usize;
        part.extend_from_slice(
            &frame.bgra()[(row + left as usize) * 4..(row + right as usize) * 4],
        );
    }
    let size = [right - left, bottom - top].map(|length| length as u32);
    Frame::from_bgra(size[0], size[1], frame.dpi(), part).ok()
}

/// The end of what the app printed.
pub fn last_lines(path: &Path) -> Result<Vec<String>> {
    const MOST_LINES: usize = 20;
    const MOST_CHARS: usize = 400;
    const MOST_BYTES: u64 = 16 * 1024;
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(MOST_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(MOST_BYTES).read_to_end(&mut bytes)?;
    let output = String::from_utf8_lossy(&bytes);
    let lines: Vec<_> = output
        .lines()
        .map(|line| line.trim_end().chars().take(MOST_CHARS).collect::<String>())
        .filter(|line| !line.is_empty())
        .collect();
    Ok(lines[lines.len().saturating_sub(MOST_LINES)..].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_is_found_by_id_first() {
        let control =
            |id: &str, name: &str| Control::new(id, "button", name, Rect::new(0, 0, 1, 1));
        let controls = [
            control("save", "Save"),
            control("3", "Save as"),
            control("4", "Open"),
        ];
        let ids = |text| -> Vec<_> {
            find(&controls, text)
                .iter()
                .map(|control| control.id.as_str())
                .collect()
        };
        assert_eq!(ids("save"), ["save"]);
        assert_eq!(ids("SAVE"), ["save", "3"]);
        assert_eq!(ids("open"), ["4"]);
        assert!(ids("close").is_empty());
    }

    #[test]
    fn harm_replaces_any_other_reason() {
        let closed = Value::from(reason("closed"));
        let harm = harmed("a window came on top");
        assert!(replaces(&Value::Null, &reason("idle")));
        assert!(!replaces(&closed, &reason("idle")));
        assert!(replaces(&closed, &harm));
        assert!(!replaces(&Value::from(harm.clone()), &harm));
    }

    #[test]
    fn a_command_that_was_told_of_a_hang_is_not_done_later() {
        let shared = Shared {
            name: "app".into(),
            folder: PathBuf::new(),
            note: Mutex::new(Value::Null),
            stage: OnceLock::new(),
            profile: OnceLock::new(),
            busy: Mutex::new(Some(("click:save".into(), Instant::now()))),
            last: Mutex::new(Instant::now()),
            talking: AtomicUsize::new(0),
            closing: AtomicBool::new(false),
            finished: Mutex::new(None),
            finish: Condvar::new(),
        };
        let name = format!("winstage-test-turn-{}", std::process::id());
        let listener = Listener::new(&name, 1).unwrap();
        let command = pipe::open(&name, Duration::from_secs(1)).unwrap().unwrap();
        let pipe = Arc::new(listener.accept_one().unwrap());
        let turn = || Turn {
            pipe: pipe.clone(),
            over: AtomicBool::new(false),
        };
        let (_reply, replies) = channel();
        let told = |turn: &Turn| {
            let answer = wait_for_app(&shared, &replies, turn).unwrap();
            answer["problems"][0].as_str().unwrap().to_string()
        };
        let waits = turn();
        assert!(told(&waits).contains("Nothing of this command was done"));
        assert!(!waits.take(), "it is done after all");
        // One that hangs itself has done something.
        let hangs = turn();
        assert!(hangs.take());
        assert!(!told(&hangs).contains("Nothing"));
        // The command has gone away.
        let left = turn();
        drop(command);
        assert!(!left.take());
    }

    #[test]
    fn a_cut_stays_within_the_picture() {
        let frame = Frame::from_bgra(40, 30, [96.0; 2], vec![0; 40 * 30 * 4]).unwrap();
        let size = |x, y, width, height| {
            cut(&frame, Rect::new(x, y, width, height)).map(|part| part.size())
        };
        assert_eq!(size(10, 10, 4, 4), Some([20, 20]));
        assert_eq!(size(-5, 0, 10, 100), Some([13, 30]));
        assert_eq!(size(60, 0, 10, 10), None);
    }
}
