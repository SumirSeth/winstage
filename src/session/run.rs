//! `winstage run`: one app from its start to its end, in a host process on a
//! hidden desktop, as for a session. [`Run::ask`] is the command's side and
//! [`main`] the host's.
//!
//! The host always ends the app. It holds the app's job, so the app cannot
//! outlive it. It stops when the steps are over or one fails, when the guard or
//! the time limit ends the app, when the command says so after Ctrl+C, and
//! when the command is gone.

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{RecvTimeoutError, channel},
    },
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use windows::Win32::System::Com::CoCreateGuid;
use winstage::{Control, Result, Step, hidden_desktop::Stage};

use super::{
    App, Start, Trouble,
    client::Harmed,
    host::{NOT_HIDDEN, OUTPUT, TAKEN},
    pipe::{self, Listener},
    process::Host,
};
use crate::{
    checks::{self, Check, Task, kept},
    cli::exit_code,
};

/// The hidden command that is the host.
pub const HOST: &str = "run-host";
/// How long an app may take to show its first window.
const WINDOW: Duration = Duration::from_secs(20);
/// How long the host may take to end an app that it has been told to stop.
/// After that it ends itself, which ends any app.
const TO_END: Duration = Duration::from_secs(10);

/// How the app's run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Exited(u32),
    /// Its steps were over, or one failed, and it was still open.
    AfterSteps,
    NoWindow,
    TimedOut,
    Cancelled,
}

/// What came of the steps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    /// The controls before the first step.
    pub before: Vec<Value>,
    /// Some of them were not read.
    pub before_cut: bool,
    /// With `step`, `ok`, `error`, `controls`, `picture`, `at` and `ms`.
    pub steps: Vec<Value>,
    /// Why the app could not be used at all.
    pub trouble: Option<String>,
    /// What reached the user's desktop.
    pub harm: Option<String>,
    /// A check has found the exit code right.
    pub exit_expected: bool,
    /// Frames that could not be captured, and why the first one.
    pub lost: Option<(u64, String)>,
}

/// Set by Ctrl+C.
static CANCELLED: AtomicBool = AtomicBool::new(false);

pub struct Run<'a> {
    pub app: &'a Path,
    pub args: &'a [OsString],
    /// Variables to set for the app.
    pub env: &'a [(OsString, OsString)],
    pub steps: &'a [Task],
    pub record: bool,
    pub timeout: Duration,
    /// Takes the app's output, its pictures and the recording.
    pub out: &'a Path,
}

impl Run<'_> {
    /// Has a host do it, and waits until that has ended. How the app ended,
    /// after how long, and what came of the steps. Fails with [`Harmed`] if the
    /// host gave no answer, since then nobody has looked at the user's desktop.
    pub fn ask(&self) -> Result<(Ended, Duration, Record)> {
        if unsafe { SetConsoleCtrlHandler(on_ctrl, 1) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let pipe = format!("winstage-run-{:?}", unsafe { CoCreateGuid()? });
        let mut args = vec![
            OsStr::new(HOST),
            OsStr::new(&pipe),
            self.out.as_os_str(),
            self.app.as_os_str(),
        ];
        args.extend(self.args.iter().map(OsString::as_os_str));
        // It belongs to this command, and goes with it.
        let host = Host::start(&args, self.env, false)?;
        let answer = self.answer_of(&host, &pipe);
        if !matches!(answer, Ok(Some(_))) || !host.wait(TO_END) {
            host.kill();
        }
        let answer = answer?.ok_or_else(|| {
            Harmed { message: "winstage ended the app, but could not look whether something on your desktop has changed: its host process gave no answer".into(), at: None }
        })?;
        read(&answer)
    }

    /// `None` if the host ends without one, or takes far too long.
    fn answer_of(&self, host: &Host, name: &str) -> Result<Option<Value>> {
        let pipe = host
            .connect(name)?
            .ok_or("winstage's host process found its pipe taken")?;
        let steps: Vec<_> = self.steps.iter().map(ToString::to_string).collect();
        let request = json!({
            "steps": steps,
            "record": self.record,
            "timeout": self.timeout.as_millis() as u64,
        });
        if (&pipe)
            .write_all(format!("{request}\n").as_bytes())
            .is_err()
        {
            return Ok(None);
        }
        // The host is quicker than this. Only one that is stuck is not.
        let mut left = self.timeout.saturating_add(3 * TO_END);
        let mut since = Instant::now();
        let mut told = false;
        loop {
            match pipe::has_data(&pipe) {
                Ok(true) => break,
                Ok(false) if since.elapsed() < left => {}
                _ => return Ok(None),
            }
            if CANCELLED.load(SeqCst) && !told {
                told = true;
                (left, since) = (2 * TO_END, Instant::now());
                let _ = (&pipe).write_all(b"cancel\n");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut line = String::new();
        let read = BufReader::new(&pipe).read_line(&mut line);
        if read.is_err() || !line.ends_with('\n') {
            return Ok(None);
        }
        Ok(Some(serde_json::from_str(&line)?))
    }
}

/// Windows calls this on a thread of its own.
unsafe extern "system" fn on_ctrl(event: u32) -> i32 {
    const CTRL_CLOSE_EVENT: u32 = 2;
    CANCELLED.store(true, SeqCst);
    if event >= CTRL_CLOSE_EVENT {
        // Windows ends this process when the handler returns. Leave time to clean up.
        std::thread::sleep(Duration::from_secs(4));
    }
    1
}

// Declared here so the library's `windows` features stay as they are.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(handler: unsafe extern "system" fn(u32) -> i32, add: i32) -> i32;
}

/// The host's answer, for [`read`].
fn write(result: Result<(Ended, Duration, Record)>) -> Value {
    let (ended, time, record) = match result {
        Ok(result) => result,
        Err(cause) => return json!({ "error": cause.to_string() }),
    };
    let (ended, code) = match ended {
        Ended::Exited(code) => ("exited", Some(code)),
        Ended::AfterSteps => ("after_steps", None),
        Ended::NoWindow => ("no_window", None),
        Ended::TimedOut => ("timed_out", None),
        Ended::Cancelled => ("cancelled", None),
    };
    json!({
        "ended": ended,
        "exit_code": code,
        "seconds": time.as_secs_f64(),
        "before": record.before,
        "before_cut": record.before_cut,
        "steps": record.steps,
        "trouble": record.trouble,
        "harm": record.harm,
        "exit_expected": record.exit_expected,
        "lost": record.lost,
    })
}

fn read(answer: &Value) -> Result<(Ended, Duration, Record)> {
    if let Some(cause) = answer["error"].as_str() {
        return Err(cause.into());
    }
    let ended = match (answer["ended"].as_str(), answer["exit_code"].as_u64()) {
        (Some("exited"), Some(code)) => Ended::Exited(code as u32),
        (Some("after_steps"), _) => Ended::AfterSteps,
        (Some("no_window"), _) => Ended::NoWindow,
        (Some("timed_out"), _) => Ended::TimedOut,
        (Some("cancelled"), _) => Ended::Cancelled,
        _ => return Err("winstage's host process gave an unknown answer. This is a bug".into()),
    };
    let list = |name: &str| answer[name].as_array().cloned().unwrap_or_default();
    let words = |value: &Value| value.as_str().map(String::from);
    let lost = &answer["lost"];
    let record = Record {
        before: list("before"),
        before_cut: answer["before_cut"] == true,
        steps: list("steps"),
        trouble: words(&answer["trouble"]),
        harm: words(&answer["harm"]),
        exit_expected: answer["exit_expected"] == true,
        lost: lost[0].as_u64().zip(words(&lost[1])),
    };
    let seconds = answer["seconds"].as_f64().unwrap_or_default();
    Ok((ended, Duration::from_secs_f64(seconds), record))
}

/// Ends the app from another thread, once: why, and the app when it is there.
#[derive(Default)]
struct Stop(Mutex<(Option<Ended>, Option<Arc<Stage>>)>);

impl Stop {
    fn now(&self, why: Ended) {
        let stage = {
            let mut stop = super::host::lock(&self.0);
            stop.0.get_or_insert(why);
            stop.1.clone()
        };
        if let Some(stage) = stage {
            let _ = stage.end();
        }
    }

    fn set_stage(&self, stage: Arc<Stage>) {
        let mut stop = super::host::lock(&self.0);
        if stop.0.is_some() {
            // The other thread came too early to end it.
            let _ = stage.end();
        }
        stop.1 = Some(stage);
    }

    fn why(&self) -> Option<Ended> {
        super::host::lock(&self.0).0
    }
}

struct Config {
    out: PathBuf,
    app: PathBuf,
    args: Vec<OsString>,
    steps: Vec<Task>,
    record: bool,
}

/// The host. Nothing is printed: nobody reads it.
pub fn main(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    if super::desktop::require_hidden().is_err() {
        return ExitCode::from(NOT_HIDDEN);
    }
    let mut next = || args.next().unwrap_or_default();
    let pipe = next();
    let (out, app) = (next().into(), next().into());
    let Ok(listener) = Listener::new(&pipe.to_string_lossy(), 1) else {
        return ExitCode::from(TAKEN);
    };
    match serve(listener, out, app, args.collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn serve(listener: Listener, out: PathBuf, app: PathBuf, args: Vec<OsString>) -> Result<()> {
    // The command may be gone before it has asked for anything.
    let (asked, wait_for_it) = channel::<()>();
    std::thread::spawn(move || {
        if wait_for_it.recv_timeout(TO_END) == Err(RecvTimeoutError::Timeout) {
            std::process::exit(1);
        }
    });
    let pipe = Arc::new(listener.accept_one()?);
    let mut line = String::new();
    let mut reader = BufReader::new(&*pipe);
    reader.read_line(&mut line)?;
    let cancelled = !reader.buffer().is_empty();
    drop(asked);
    let request: Value = serde_json::from_str(&line)?;
    let config = Config {
        out,
        app,
        args,
        steps: super::host::tasks(&request)?,
        record: request["record"] == true,
    };
    let timeout = Duration::from_millis(request["timeout"].as_u64().unwrap_or_default());
    let start = Instant::now();
    let stop = Arc::new(Stop::default());
    std::thread::spawn({
        let (pipe, stop) = (pipe.clone(), stop.clone());
        move || {
            stop.now(watch(&pipe, cancelled, start, timeout));
            // Something holds the thread that has the app.
            std::thread::sleep(TO_END);
            std::process::exit(1);
        }
    });
    // A thread of its own, because it goes to the app's desktop.
    let used = std::thread::spawn({
        let stop = stop.clone();
        move || use_app(&config, start, &stop)
    });
    let used = used
        .join()
        .unwrap_or_else(|_| Err("winstage itself failed. This is a bug".into()));
    let result = used.map(|(ended, mut record)| {
        let ended = stop.why().unwrap_or(ended);
        if ended == Ended::TimedOut {
            // It comes from the end that this process put to the app.
            record.trouble = None;
        }
        // How long it takes until all is gone says nothing about the app.
        let time = match ended {
            Ended::TimedOut => timeout,
            _ => start.elapsed(),
        };
        (ended, time, record)
    });
    writeln!(&*pipe, "{}", write(result))?;
    // Until the command has read it.
    pipe.sync_all()?;
    Ok(())
}

/// Waits for a reason to end the app early: the command has said something,
/// which can only be to cancel, or is gone, or the time is over.
fn watch(pipe: &File, cancelled: bool, start: Instant, timeout: Duration) -> Ended {
    if cancelled {
        return Ended::Cancelled;
    }
    loop {
        if !matches!(pipe::has_data(pipe), Ok(false)) {
            return Ended::Cancelled;
        }
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Ended::TimedOut;
        }
        std::thread::sleep(left.min(Duration::from_millis(20)));
    }
}

/// Opens the app, does the steps, and ends it.
fn use_app(config: &Config, start: Instant, stop: &Stop) -> Result<(Ended, Record)> {
    let mut record = Record::default();
    let recording = config.out.join("recording.wsr");
    let output = File::create_new(config.out.join(OUTPUT))?;
    let mut app = App::start(&Start {
        app: &config.app,
        args: &config.args,
        output: &output,
        recording: config.record.then_some(&recording),
    })?;
    stop.set_stage(app.stage());
    let ended = match app.wait_until_ready(WINDOW) {
        Ok(true) if config.record && !app.is_inside() => {
            record.trouble = Some("Only an app with the winstage library in it can be recorded. docs/adopting.md says how to add it. Without --flicker and --record, any app can be run".into());
            Ended::AfterSteps
        }
        Ok(true) => match do_steps(&mut app, config, start, &mut record) {
            Some(code) => Ended::Exited(code),
            None => Ended::AfterSteps,
        },
        Ok(false) => Ended::NoWindow,
        Err(Trouble::Exited(code)) => {
            record.trouble = Some(format!(
                "The app ended before it showed a window, with exit code {}. If it allows one instance only, it may have found the copy that is already open.",
                exit_code(code)
            ));
            Ended::Exited(code)
        }
        Err(Trouble::Failed(cause)) => {
            record.trouble = Some(format!("The app cannot be used: {cause}."));
            Ended::AfterSteps
        }
        Err(Trouble::Harm(_)) => Ended::AfterSteps,
    };
    if app.is_inside() {
        if ended == Ended::AfterSteps {
            let finished = app.inside().finish();
            if let Err(cause) = finished
                && config.record
            {
                record.trouble = Some(format!("The recording could not be closed: {cause}."));
            }
        }
        record.lost = app.inside().lost.take();
    }
    record.harm = app.finish();
    Ok((ended, record))
}

/// The exit code if the app ends meanwhile.
fn do_steps(app: &mut App, config: &Config, start: Instant, record: &mut Record) -> Option<u32> {
    let list = |app: &mut App| -> std::result::Result<Vec<Value>, Trouble> {
        Ok(app.controls()?.iter().map(Control::to_json).collect())
    };
    match list(app) {
        Ok(controls) => {
            record.before = controls;
            record.before_cut = app.is_cut();
        }
        Err(Trouble::Exited(code)) => return Some(code),
        Err(Trouble::Failed(cause)) => {
            record.trouble = Some(format!("The app's controls cannot be listed: {cause}."));
            return None;
        }
        Err(Trouble::Harm(_)) => return None,
    }
    let kept = kept::folder(&std::env::current_dir().unwrap_or_default());
    let places = checks::Places {
        kept: &kept,
        out: &config.out,
    };
    let mut exited = None;
    while record.steps.len() < config.steps.len() {
        let left = &config.steps[record.steps.len()..];
        let checks = checks::leading(left);
        if !checks.is_empty() {
            let begun = Instant::now();
            let verdicts = match checks::ask(app, &checks, &mut exited, &places) {
                Ok(verdicts) => verdicts,
                // The end of the app finds it again.
                Err(_) => break,
            };
            let fine = verdicts.iter().all(|verdict| verdict.is_ok());
            let controls = match exited {
                Some(_) => None,
                None => list(app).ok(),
            };
            for ((task, _), verdict) in left.iter().zip(&checks).zip(verdicts) {
                let mut done = json!({ "step": task.to_string(), "ok": verdict.is_ok() });
                done["at"] = json!((begun - start).as_secs_f64() * 1000.0);
                done["ms"] = json!(begun.elapsed().as_secs_f64() * 1000.0);
                if let Some(controls) = &controls {
                    done["controls"] = json!(controls);
                    done["controls_cut"] = json!(app.is_cut());
                }
                if let Err(miss) = verdict {
                    done["error"] = json!(miss.why);
                    if let Some(picture) = miss.picture {
                        done["picture"] = json!(picture.to_string_lossy());
                    }
                }
                record.steps.push(done);
            }
            record.exit_expected |= fine
                && checks
                    .iter()
                    .any(|(check, _)| matches!(check, Check::Exited(_)));
            if !fine {
                break;
            }
            continue;
        }
        if exited.is_some() {
            break;
        }
        let Task::Step(step) = &left[0] else { break };
        let begun = Instant::now();
        let mut done = json!({ "step": step.to_string(), "ok": true });
        done["at"] = json!((begun - start).as_secs_f64() * 1000.0);
        let result = app.step(step).and_then(|picture| {
            if let (Some(shown), Step::Picture(name)) = (picture, step)
                && let Some(frame) = &shown.frame
            {
                let folder = config.out.join("pictures");
                let path = folder.join(format!("{}.png", name.display()));
                fs::create_dir_all(folder)
                    .map_err(Into::into)
                    .and_then(|()| frame.save_png(&path))
                    .map_err(|cause| Trouble::Failed(format!("cannot save it: {cause}")))?;
                done["picture"] = json!(path.to_string_lossy());
                if !shown.notes.is_empty() {
                    done["note"] = json!(shown.notes.join(". "));
                }
                if let Some(done) = done.as_object_mut() {
                    shown.tell(["shows", "lacks"], done);
                }
            }
            Ok(())
        });
        if let Some(at) = app.began.take() {
            done["at"] = json!(at);
        }
        done["ms"] = json!(begun.elapsed().as_secs_f64() * 1000.0);
        let failed = match result {
            Ok(()) => false,
            Err(Trouble::Exited(code)) => {
                // The app did as it was told and closed.
                if code == 0 && matches!(step, Step::Action(_)) {
                    done["closed"] = json!(true);
                    record.steps.push(done);
                } else if checks::leading(&left[1..])
                    .iter()
                    .any(|(check, _)| matches!(check, Check::Exited(_)))
                {
                    // The next check judges that.
                    record.steps.push(done);
                } else {
                    return Some(code);
                }
                exited = Some(code);
                continue;
            }
            Err(Trouble::Failed(cause) | Trouble::Harm(cause)) => {
                done["ok"] = json!(false);
                done["error"] = json!(cause);
                true
            }
        };
        match list(app) {
            Ok(controls) => {
                done["controls"] = json!(controls);
                done["controls_cut"] = json!(app.is_cut());
            }
            Err(Trouble::Exited(code)) => {
                record.steps.push(done);
                return Some(code);
            }
            Err(Trouble::Failed(cause)) if !failed => {
                done["ok"] = json!(false);
                done["error"] = json!(cause);
            }
            Err(_) => {}
        }
        let over = done["ok"] == false;
        record.steps.push(done);
        if over {
            break;
        }
    }
    exited
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_read_as_it_was_written() {
        let full = Record {
            before: vec![json!({ "id": "a" })],
            before_cut: true,
            steps: vec![json!({ "step": "click:a", "ok": true, "at": 12.345678 })],
            trouble: Some("It cannot.".into()),
            harm: Some("Something changed".into()),
            exit_expected: true,
            lost: Some((2, "bad target".into())),
        };
        let time = Duration::from_millis(1500);
        for ended in [
            Ended::Exited(0xc000_0005),
            Ended::AfterSteps,
            Ended::NoWindow,
            Ended::TimedOut,
            Ended::Cancelled,
        ] {
            for record in [Record::default(), full.clone()] {
                let line = write(Ok((ended, time, record.clone()))).to_string();
                let answer = read(&serde_json::from_str(&line).unwrap()).unwrap();
                assert_eq!(answer, (ended, time, record));
            }
        }
        let failed = read(&write(Err("no such app".into())));
        assert_eq!(failed.unwrap_err().to_string(), "no such app");
        assert!(read(&json!({})).is_err());
    }

    /// Both ends in this process, without a host or an app.
    #[test]
    fn a_command_that_cancels_or_is_gone_ends_the_run() {
        let ends = |name: &str| {
            let name = format!("winstage-test-{name}-{}", std::process::id());
            let listener = Listener::new(&name, 1).unwrap();
            let command = pipe::open(&name, Duration::from_secs(1)).unwrap().unwrap();
            (listener.accept_one().unwrap(), command)
        };
        let (minute, start) = (Duration::from_secs(60), Instant::now());
        let (host, command) = ends("quiet");
        let short = Duration::from_millis(100);
        assert_eq!(watch(&host, false, start, short), Ended::TimedOut);
        assert!(start.elapsed() >= short);
        drop(command);
        assert_eq!(watch(&host, false, start, minute), Ended::Cancelled);
        let (host, command) = ends("cancels");
        (&command).write_all(b"cancel\n").unwrap();
        assert_eq!(watch(&host, false, start, minute), Ended::Cancelled);
        let (host, _command) = ends("early");
        assert_eq!(watch(&host, true, start, minute), Ended::Cancelled);
    }

    #[test]
    fn the_first_reason_to_stop_counts() {
        let stop = Stop::default();
        assert_eq!(stop.why(), None);
        stop.now(Ended::TimedOut);
        stop.now(Ended::Cancelled);
        assert_eq!(stop.why(), Some(Ended::TimedOut));
    }
}
