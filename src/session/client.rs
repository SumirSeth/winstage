//! How a command finds, starts and asks a session.

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, SystemTime},
};

use serde_json::{Value, json};
use winstage::Result;

use super::{
    host::{self, NOTE, VERSION, now},
    pipe,
    process::Host,
};

/// The hidden command that is the host.
pub const HOST: &str = "session-host";

/// Pictures stay this long after their session, for whoever still looks at them.
const KEEP: Duration = Duration::from_secs(24 * 3600);

pub struct Session {
    pub name: String,
    pub status: Value,
}

/// Something reached the user's desktop. Not a problem of the app under test,
/// but a reason to stop.
#[derive(Debug)]
pub struct Harmed {
    pub message: String,
    /// When its session ended, if this is from its note.
    pub at: Option<u64>,
}

impl std::fmt::Display for Harmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(f)
    }
}

impl std::error::Error for Harmed {}

fn prefix() -> Result<String> {
    Ok(format!("winstage-{}-", pipe::user()?))
}

fn root() -> PathBuf {
    std::env::temp_dir().join("winstage")
}

/// All sessions that are open, by name.
pub fn all() -> Result<Vec<Session>> {
    let names = pipe::names(&prefix()?);
    let sessions = names.into_iter().filter_map(|name| {
        // One that has just ended is none.
        let status = ask(&name, &json!({ "do": "status" })).ok()??;
        Some(Session { name, status })
    });
    Ok(sessions.collect())
}

/// The session that a command is for: the one with this name, or the only one
/// that was opened from this folder or one above or below it.
pub fn choose(name: Option<&str>) -> Result<String> {
    if let Some(name) = name {
        return Ok(name.into());
    }
    let here = std::env::current_dir()?;
    let sessions = all()?;
    let near: Vec<_> = sessions
        .iter()
        .filter(|session| is_near(&here, session.status["dir"].as_str()))
        .collect();
    let list = |sessions: &[&Session]| {
        let lines = sessions.iter().map(|session| {
            let app = session.status["app"].as_str().unwrap_or_default();
            format!("\n  {}  {app}", session.name)
        });
        lines.collect::<String>()
    };
    match near[..] {
        [one] => Ok(one.name.clone()),
        [] => Err(match last_ended(&here) {
            Some(name) => return Err(why_not_open(&name)),
            None if sessions.is_empty() => {
                "no session is open. Open one: winstage open APP".to_string()
            }
            None => format!(
                "no session was opened from this folder. Open one: winstage open APP. Or name one with -s NAME:{}",
                list(&sessions.iter().collect::<Vec<_>>())
            ),
        }
        .into()),
        _ => Err(format!("several sessions are open. Name one with -s NAME:{}", list(&near)).into()),
    }
}

fn is_near(here: &Path, dir: Option<&str>) -> bool {
    let above = |above: &Path, below: &Path| {
        // Everybody works below the user's own folder, so that says nothing.
        let home = std::env::var_os("USERPROFILE").unwrap_or_default();
        below.starts_with(above) && !Path::new(&home).starts_with(above)
    };
    dir.map(Path::new)
        .is_some_and(|dir| dir == here || above(dir, here) || above(here, dir))
}

/// The session from around here that ended last.
fn last_ended(here: &Path) -> Option<String> {
    let entries = fs::read_dir(root()).ok()?.flatten();
    entries
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            let note = read_note(&name)?;
            is_near(here, note["dir"].as_str())
                .then(|| (note["ended"]["at"].as_u64().unwrap_or(0), name))
        })
        .max()
        .map(|(_, name)| name)
}

/// The exit code of an app whose session is over, to check it later.
pub fn exit_code_of(name: Option<&str>) -> Option<(String, u32)> {
    let name = match name {
        Some(name) => name.to_string(),
        None => {
            let here = std::env::current_dir().ok()?;
            let near = |session: &Session| is_near(&here, session.status["dir"].as_str());
            if all().ok()?.iter().any(near) {
                return None;
            }
            last_ended(&here)?
        }
    };
    let code = read_note(&name)?["ended"]["exit_code"].as_u64()?;
    Some((name, code as u32))
}

fn read_note(name: &str) -> Option<Value> {
    serde_json::from_slice(&fs::read(root().join(name).join(NOTE)).ok()?).ok()
}

fn nothing_open(name: &str) -> String {
    format!("no session {name:?} is open. See all: winstage sessions. Open one: winstage open APP")
}

/// What became of a session that is over.
fn ended(name: &str) -> Option<String> {
    let note = read_note(name)?;
    let again = format!("Open it again: {}", open_command(&note));
    let end = &note["ended"];
    let ago = match end["at"].as_u64().map(|at| now().saturating_sub(at)) {
        Some(seconds @ 0..120) => format!("{seconds} s ago"),
        Some(seconds) => format!("{} min ago", seconds / 60),
        None => String::new(),
    };
    Some(match end["why"].as_str() {
        Some("closed") => format!("{name} was closed {ago}. {again}"),
        Some("idle") => format!("{name} was not used for a while and ended {ago}. {again}"),
        Some("exited") => {
            let code = end["exit_code"].as_u64().unwrap_or(0) as u32;
            let mut text = format!(
                "the app of {name} ended {ago} with exit code {}. {again}",
                crate::cli::exit_code(code)
            );
            if let Some(lines) = end["app_output_end"].as_array() {
                text.push_str("\nIts last lines:");
                for line in lines.iter().filter_map(Value::as_str) {
                    text.push_str(&format!("\n  {line}"));
                }
            }
            text
        }
        Some("broken") => {
            format!("winstage itself failed, and ended {name} {ago}. This is a bug. {again}")
        }
        Some(_) => format!("{name} could not be started. {again}"),
        None => format!(
            "{name} is gone: its host process was ended from outside, and the app with it. If your tool ends all processes after each command, use winstage run instead. {again}"
        ),
    })
}

/// How a person would type it.
fn open_command(note: &Value) -> String {
    let mut line = String::from("winstage open");
    let args = note["args"].as_array().into_iter().flatten();
    for arg in std::iter::once(&note["app"])
        .chain(args)
        .filter_map(Value::as_str)
    {
        line.push(' ');
        if arg.is_empty() || arg.contains([' ', '"']) {
            line.push_str(&format!("\"{arg}\""));
        } else {
            line.push_str(arg);
        }
    }
    line
}

/// Asks a session and waits for the answer.
pub fn request(name: &str, request: Value) -> Result<Value> {
    if let Some(answer) = ask(name, &request)? {
        return Ok(answer);
    }
    Err(why_not_open(name))
}

/// `None` if there is no such session, or it ended instead of answering.
fn ask(name: &str, request: &Value) -> Result<Option<Value>> {
    match pipe::open(&format!("{}{name}", prefix()?), Duration::from_secs(10))? {
        Some(pipe) => ask_through(pipe, name, request),
        None => Ok(None),
    }
}

fn ask_through(pipe: File, name: &str, request: &Value) -> Result<Option<Value>> {
    let host = pipe::server(&pipe)?;
    let mut request = request.clone();
    request["v"] = VERSION.into();
    let mut line = String::new();
    let written = (&pipe).write_all(format!("{request}\n").as_bytes());
    let read = written.and_then(|()| BufReader::new(&pipe).read_line(&mut line));
    let over = !matches!(read, Ok(length) if length > 0);
    if over || request["do"] == "close" {
        drop(pipe);
        // Then the note is written, the app's files are free, and so is the name.
        if !pipe::wait_for_end(host, Duration::from_secs(10)) {
            return Err(format!("the host of {name}, process {host}, does not end").into());
        }
    }
    if over {
        return Ok(None);
    }
    Ok(Some(serde_json::from_str(&line)?))
}

pub fn why_not_open(name: &str) -> Box<dyn std::error::Error + Send + Sync> {
    let end = read_note(name).map(|note| note["ended"].clone());
    if let Some(harm) = end.as_ref().and_then(|end| end["message"].as_str()) {
        return Harmed {
            message: harm.into(),
            at: end.as_ref().and_then(|end| end["at"].as_u64()),
        }
        .into();
    }
    ended(name).unwrap_or_else(|| nothing_open(name)).into()
}

/// Ends a session. False if there was none, or its app had ended by itself. Fails with [`Harmed`] if the
/// session is over, but the user's desktop is not as it was before.
pub fn close(name: &str) -> Result<bool> {
    let Some(answer) = ask(name, &json!({ "do": "close" }))? else {
        return Ok(false);
    };
    match answer["user_desktop"].as_str() {
        Some(harm) => Err(Harmed {
            message: harm.into(),
            at: None,
        }
        .into()),
        // Its app may have ended a moment before, and the host was still there.
        None => Ok(exit_code_of(Some(name)).is_none()),
    }
}

pub struct Open {
    pub app: PathBuf,
    pub args: Vec<OsString>,
    /// Chosen by the caller, or made from the app's file name.
    pub name: Option<String>,
    pub idle: Duration,
    pub wait: Duration,
    /// Variables to set for the app.
    pub env: Vec<(OsString, OsString)>,
    /// The session ends with this process, however that ends.
    pub owned: bool,
}

/// Starts a session. One that already runs the same file makes room for it, so
/// that an agent has one app of each kind, and always the latest.
pub fn open(open: &Open) -> Result<Value> {
    sweep();
    let path = open.app.to_string_lossy();
    let stem = open.app.file_stem().unwrap_or_default().to_string_lossy();
    let base = open.name.clone().unwrap_or_else(|| short_name(&stem));
    let mut replaced = false;
    for _ in 0..10 {
        let sessions = all()?;
        let mut name = base.clone();
        let same = sessions.iter().find(|session| match &open.name {
            Some(name) => session.name == *name,
            None => {
                session.status["app"]
                    .as_str()
                    .is_some_and(|app| app.eq_ignore_ascii_case(&path))
                    && is_numbered(&session.name, &base)
            }
        });
        if let Some(same) = same {
            let runs = same.status["app"].as_str().unwrap_or_default();
            if !runs.eq_ignore_ascii_case(&path) {
                return Err(format!(
                    "the session {base} runs another app, {runs}. Choose another name, or close it first: winstage close {base}"
                )
                .into());
            }
            name = same.name.clone();
            replaced |= close(&name)?;
        } else if open.name.is_none() {
            let taken = |name: &str| sessions.iter().any(|session| session.name == name);
            let mut number = 1;
            while taken(&name) {
                number += 1;
                name = format!("{base}-{number}");
            }
        }
        let folder = root().join(&name);
        fs::create_dir_all(&folder)
            .map_err(|cause| format!("cannot create {}: {cause}", folder.display()))?;
        let host = start_host(open, &name, &folder)?;
        if let Some(mut answer) = first_answer(&name, &host)? {
            if replaced {
                answer["replaced"] = true.into();
            }
            return Ok(answer);
        }
        // Another command took the name just now.
    }
    Err(format!("the session name {base:?} keeps being taken by other commands").into())
}

/// `clock`, or `clock-2` and so on.
fn is_numbered(name: &str, base: &str) -> bool {
    name.strip_prefix(base).is_some_and(|rest| {
        rest.is_empty()
            || rest
                .strip_prefix('-')
                .is_some_and(|number| number.parse::<u32>().is_ok())
    })
}

/// Waits for the host's pipe and its answer. `None` if it found its name taken.
fn first_answer(name: &str, host: &Host) -> Result<Option<Value>> {
    let Some(pipe) = host.connect(&format!("{}{name}", prefix()?))? else {
        return Ok(None);
    };
    match ask_through(pipe, name, &json!({ "do": "open" }))? {
        Some(answer) => Ok(Some(answer)),
        None => Err(why_not_open(name)),
    }
}

/// Deletes what sessions left more than a day ago.
fn sweep() {
    let old = |path: &Path| {
        let written = fs::metadata(path.join(NOTE)).and_then(|note| note.modified());
        written.is_ok_and(|written| {
            SystemTime::now()
                .duration_since(written)
                .is_ok_and(|age| age > KEEP)
        })
    };
    for entry in fs::read_dir(root()).into_iter().flatten().flatten() {
        let path = entry.path();
        // Only what a session wrote has a note, and one that runs has a pipe.
        let open = |name: &OsStr| {
            prefix().is_ok_and(|prefix| {
                pipe::names(&prefix)
                    .iter()
                    .any(|open| OsStr::new(open) == name)
            })
        };
        if old(&path) && !open(&entry.file_name()) {
            let _ = fs::remove_dir_all(path);
        }
    }
}

/// A name that is easy to type and fits a file name.
pub fn short_name(stem: &str) -> String {
    let mut name = String::new();
    for letter in stem.chars().flat_map(char::to_lowercase) {
        if letter.is_alphanumeric() || letter == '_' {
            name.push(letter);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let name: String = name.trim_matches('-').chars().take(40).collect();
    if name.is_empty() { "app".into() } else { name }
}

fn start_host(open: &Open, name: &str, folder: &Path) -> Result<Host> {
    let pipe = OsString::from(format!("{}{name}", prefix()?));
    let numbers = [open.idle, open.wait].map(|time| OsString::from(time.as_millis().to_string()));
    let owner = if open.owned { std::process::id() } else { 0 };
    let owner = OsString::from(owner.to_string());
    let mut args = vec![
        OsStr::new(HOST),
        &pipe,
        OsStr::new(name),
        folder.as_os_str(),
        &numbers[0],
        &numbers[1],
        &owner,
        open.app.as_os_str(),
    ];
    args.extend(open.args.iter().map(OsString::as_os_str));
    // It stays when the command is over. One that is owned ends by itself then,
    // and has the time to do so properly.
    Host::start(&args, &open.env, true)
}

/// The other side of `start_host`.
pub fn become_host(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    let mut next = || args.next().unwrap_or_default();
    let config = host::Config {
        pipe: next().to_string_lossy().into(),
        name: next().to_string_lossy().into(),
        folder: next().into(),
        idle: milliseconds(&next()),
        wait: milliseconds(&next()),
        owner: next()
            .to_str()
            .and_then(|id| id.parse().ok())
            .filter(|&id| id != 0),
        app: next().into(),
        args: args.collect(),
    };
    host::main(config)
}

fn milliseconds(number: &OsStr) -> Duration {
    let number = number.to_str().and_then(|number| number.parse().ok());
    Duration::from_millis(number.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_easy_to_type() {
        for (stem, name) in [
            ("Direct2D Clock", "direct2d-clock"),
            ("my_app (1)", "my_app-1"),
            ("ü漢", "ü漢"),
            ("...", "app"),
        ] {
            assert_eq!(short_name(stem), name);
        }
        assert!(is_numbered("clock", "clock") && is_numbered("clock-2", "clock"));
        assert!(!is_numbered("clock-face", "clock") && !is_numbered("clocks", "clock"));
    }

    #[test]
    fn a_folder_is_near_those_above_and_below() {
        let here = Path::new(r"C:\work\app");
        for (dir, near) in [
            (r"C:\work\app", true),
            (r"C:\work\app\src", true),
            (r"C:\work", true),
            (r"C:\work\application", false),
            (r"D:\work\app", false),
            (r"C:\", false),
        ] {
            assert_eq!(is_near(here, Some(dir)), near, "{dir}");
        }
        assert!(!is_near(here, None));
    }
}
