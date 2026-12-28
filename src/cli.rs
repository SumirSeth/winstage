use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};

use serde_json::{Map, Value, json};

use args::Command;

use crate::{
    checks::{self, Check, Task},
    session::{
        client::{self, Harmed, Session},
        run as run_host,
    },
};

mod args;
pub mod image;
mod mcp;
mod recording;
mod run;
mod text;

pub use image::{Area, Image};
pub use recording::Hit;
pub use run_host::Ended;

/// What a command prints, and its exit code.
struct Answer {
    code: u8,
    fields: Map<String, Value>,
}

const FINE: u8 = 0;
const FOUND: u8 = 1;
const COULD_NOT_RUN: u8 = 2;
/// Something reached the user's desktop. Stands above all others.
const HARMED: u8 = 3;

pub fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == client::HOST) {
        return client::become_host(args.skip(1));
    }
    if args.peek().is_some_and(|arg| arg == run_host::HOST) {
        return run_host::main(args.skip(1));
    }
    let mut json = args::wants_json();
    let mut opens = false;
    let answer = args::parse(args).and_then(|request| {
        json = request.json;
        opens = matches!(request.command, Command::Open(_));
        answer(&request.command)
    });
    let answer = match answer {
        Err(error) if error.is::<Harmed>() => Ok(Some(harmed(&error.to_string()))),
        other => other,
    };
    let answer = match answer {
        Ok(None) => return ExitCode::SUCCESS,
        Ok(Some(answer)) => answer,
        Err(error) if !json => {
            eprintln!("winstage: {error}");
            return ExitCode::from(COULD_NOT_RUN);
        }
        Err(error) => Answer {
            code: COULD_NOT_RUN,
            fields: fields(json!({ "ok": false, "problems": [error.to_string()] })),
        },
    };
    let text = if json {
        document(&answer.fields)
    } else if opens {
        text::of_open(&answer.fields)
    } else {
        text::of(&answer.fields)
    };
    if let Err(error) = std::io::stdout().write_all(text.as_bytes()) {
        eprintln!("winstage: cannot write to stdout: {error}");
        return ExitCode::from(COULD_NOT_RUN);
    }
    ExitCode::from(answer.code)
}

fn harmed(harm: &str) -> Answer {
    Answer {
        code: HARMED,
        fields: fields(json!({ "ok": false, "user_desktop": harm })),
    }
}

fn answer(command: &Command) -> winstage::Result<Option<Answer>> {
    let from_session = |answer: Value| {
        let mut fields = fields(answer);
        let code = if fields.contains_key("user_desktop") {
            HARMED
        } else if fields.remove("could_not_run").is_some() {
            COULD_NOT_RUN
        } else if fields["ok"] == true {
            FINE
        } else {
            FOUND
        };
        Answer { code, fields }
    };
    Ok(Some(match command {
        Command::Print(text) => {
            print!("{text}");
            return Ok(None);
        }
        Command::Open(open) => from_session(client::open(open)?),
        Command::Look(look) => {
            let session = client::choose(look.session.as_deref())?;
            let request = json!({ "do": "look", "find": look.find, "all": look.all });
            let mut answer = client::request(&session, request)?;
            if look.all {
                answer["all"] = json!(true);
            }
            from_session(answer)
        }
        Command::Do(steps) => {
            let session = client::choose(steps.session.as_deref())?;
            let steps: Vec<_> = steps.steps.iter().map(ToString::to_string).collect();
            let request = json!({ "do": "steps", "steps": steps });
            from_session(client::request(&session, request)?)
        }
        Command::Expect(expect) => {
            let name = expect.session.as_deref();
            let checks = expect.steps.iter().filter_map(Task::check);
            let checks: Vec<_> = checks.cloned().collect();
            // An app that has closed can still be asked how.
            let is_exit = |check: &Check| matches!(check, Check::Exited(_));
            let ended = || {
                let exit = checks
                    .iter()
                    .any(is_exit)
                    .then(|| client::exit_code_of(name));
                exit.flatten()
                    .map(|(name, code)| checks::of_ended(&name, &checks, code))
            };
            if let Some(answer) = ended() {
                return Ok(Some(from_session(answer)));
            }
            let steps: Vec<_> = expect.steps.iter().map(ToString::to_string).collect();
            let request = json!({ "do": "expect", "steps": steps });
            let asked = client::choose(name).and_then(|session| client::request(&session, request));
            // Or the session was just ending. Its note is there by now.
            from_session(asked.or_else(|cause| ended().ok_or(cause))?)
        }
        Command::Keep(keep) => {
            let session = client::choose(keep.session.as_deref())?;
            let request = json!({ "do": "keep", "name": keep.name });
            from_session(client::request(&session, request)?)
        }
        Command::Looks(looks) => {
            let session = client::choose(looks.session.as_deref())?;
            let steps: Vec<_> = looks.steps.iter().map(ToString::to_string).collect();
            let request = json!({ "do": "looks", "steps": steps, "sizes": looks.sizes });
            from_session(client::request(&session, request)?)
        }
        Command::Close(close) => {
            // One that ended by itself is closed, too: say how it ended.
            let ended = match (close.all, &close.names[..]) {
                (false, []) => client::exit_code_of(None).map(|(name, _)| name),
                _ => None,
            };
            let names = match (close.all, &close.names) {
                _ if ended.is_some() => ended.into_iter().collect(),
                (true, _) => client::all()?
                    .into_iter()
                    .map(|session| session.name)
                    .collect(),
                (false, names) if names.is_empty() => vec![client::choose(None)?],
                (false, names) => names.clone(),
            };
            let mut closed = Vec::new();
            let mut harm = Vec::new();
            let mut ended = Vec::new();
            let mut problems = Vec::new();
            for name in names {
                match client::close(&name) {
                    Ok(true) => closed.push(name),
                    Ok(false) if close.all => {}
                    Ok(false) => {
                        let why = client::why_not_open(&name);
                        let Some((_, code)) = client::exit_code_of(Some(&name)) else {
                            return Err(why);
                        };
                        if code != 0 {
                            problems.push(why.to_string());
                        }
                        ended.push(json!({ "session": name, "exit_code": code }));
                    }
                    // It is closed all the same, and so must be the others.
                    Err(cause) if cause.is::<Harmed>() => {
                        harm.push(cause.to_string());
                        closed.push(name);
                    }
                    Err(cause) => return Err(cause),
                }
            }
            let mut answer = match harm.is_empty() {
                true => Answer {
                    code: FINE,
                    fields: fields(json!({ "ok": true })),
                },
                false => harmed(&harm.join(". ")),
            };
            if !problems.is_empty() {
                answer.code = answer.code.max(FOUND);
                answer.fields.insert("ok".into(), false.into());
                answer.fields.insert("problems".into(), json!(problems));
            }
            if ended.is_empty() || !closed.is_empty() {
                answer.fields.insert("closed".into(), json!(closed));
            }
            if !ended.is_empty() {
                answer.fields.insert("ended".into(), json!(ended));
            }
            answer
        }
        Command::Sessions => {
            let sessions = client::all()?.into_iter().map(|Session { name, status }| {
                let mut session = json!({ "session": name });
                for field in ["app", "args", "dir", "idle", "busy"] {
                    session[field] = status[field].clone();
                }
                session
            });
            Answer {
                code: FINE,
                fields: fields(json!({ "ok": true, "sessions": sessions.collect::<Vec<_>>() })),
            }
        }
        Command::Mcp => {
            mcp::serve()?;
            return Ok(None);
        }
        Command::Run(options) => run::run(options)?,
        Command::Flicker(options) => recording::flicker(options)?,
        Command::Frames(options) => recording::frames(options)?,
    }))
}

fn fields(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        other => [("answer".to_string(), other)].into_iter().collect(),
    }
}

/// One JSON object with a line for each field and each list entry: short, and
/// still readable. What matters most comes first.
fn document(fields: &Map<String, Value>) -> String {
    const FIRST: [&str; 10] = [
        "ok",
        "user_desktop",
        "problems",
        "session",
        "app",
        "exit_code",
        "picture",
        "out",
        "report",
        "steps",
    ];
    let mut text = String::from("{");
    for (index, (name, value)) in ordered(fields, &FIRST).enumerate() {
        text.push_str(if index == 0 { "\n  " } else { ",\n  " });
        text.push_str(&format!("{}: ", json!(name)));
        match value {
            Value::Array(entries) if !entries.is_empty() => {
                let entries: Vec<_> = entries
                    .iter()
                    .map(|entry| format!("    {}", one_line(entry)))
                    .collect();
                text.push_str(&format!("[\n{}\n  ]", entries.join(",\n")));
            }
            value => text.push_str(&value.to_string()),
        }
    }
    text.push_str("\n}\n");
    text
}

/// The fields with these names, and then all others.
fn ordered<'a>(
    fields: &'a Map<String, Value>,
    first: &'a [&str],
) -> impl Iterator<Item = (&'a String, &'a Value)> {
    let named = first.iter().filter_map(|&name| fields.get_key_value(name));
    named.chain(
        fields
            .iter()
            .filter(|(name, _)| !first.contains(&name.as_str())),
    )
}

/// A list entry with the fields that identify it first.
fn one_line(entry: &Value) -> String {
    const FIRST: [&str; 9] = [
        "step", "id", "index", "ok", "error", "role", "name", "state", "ms",
    ];
    let Some(fields) = entry.as_object() else {
        return entry.to_string();
    };
    let parts: Vec<_> = ordered(fields, &FIRST)
        .map(|(name, value)| format!("{}:{value}", json!(name)))
        .collect();
    format!("{{{}}}", parts.join(","))
}

/// An exit code with its usual meaning.
pub fn exit_code(code: u32) -> String {
    let meaning = match code {
        101 => "a Rust panic",
        0xc000_0005 => "access violation",
        0xc000_001d => "illegal instruction",
        0xc000_00fd => "stack overflow",
        0xc000_0135 => "a DLL is missing",
        0xc000_0139 => "a DLL lacks a function the app needs",
        0xc000_0142 => "a DLL failed to start",
        0xc000_0374 => "heap corruption",
        0xc000_0409 => "abort or stack buffer overrun",
        0x8000_0003 => "breakpoint",
        _ if code > i32::MAX as u32 => return format!("0x{code:08X}"),
        _ => return code.to_string(),
    };
    if code > i32::MAX as u32 {
        format!("0x{code:08X} ({meaning})")
    } else {
        format!("{code} ({meaning})")
    }
}

/// The app died instead of choosing to exit.
fn is_crash(code: u32) -> bool {
    code == 101 || code & 0xf000_0000 >= 0x8000_0000
}

fn error(message: impl Into<String>) -> Box<dyn std::error::Error + Send + Sync> {
    message.into().into()
}

fn text(value: impl AsRef<OsStr>) -> String {
    value.as_ref().to_string_lossy().into_owned()
}

/// The first of `run-1`, `run-2` and so on that does not exist yet.
fn fresh_folder(parent: &Path) -> winstage::Result<PathBuf> {
    fs::create_dir_all(parent)
        .map_err(|cause| error(format!("cannot create {}: {cause}", parent.display())))?;
    let last = fs::read_dir(parent)?
        .filter_map(|entry| {
            let name = entry.ok()?.file_name();
            name.to_str()?.strip_prefix("run-")?.parse::<u32>().ok()
        })
        .max()
        .unwrap_or(0);
    let mut number = last;
    loop {
        number = number
            .checked_add(1)
            .ok_or_else(|| error(format!("no free run number in {}", parent.display())))?;
        let folder = parent.join(format!("run-{number}"));
        match fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            // Another run may have taken the number.
            Err(cause) if cause.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(cause) => {
                return Err(error(format!(
                    "cannot create {}: {cause}",
                    folder.display()
                )));
            }
        }
    }
}

fn os(value: &str) -> OsString {
    value.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_is_json_with_a_line_per_entry() {
        let text = document(&fields(json!({
            "path": r#"C:\a "b"\ü"#,
            "empty": [],
            "steps": [{ "ms": 1, "step": "click:a" }, { "step": "wait:5" }],
            "ok": true,
        })));
        assert!(text.starts_with("{\n  \"ok\": true"));
        assert!(text.contains(r#"{"step":"click:a","ms":1}"#));
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["path"], r#"C:\a "b"\ü"#);
        assert_eq!(value["steps"][1]["step"], "wait:5");
        assert_eq!(text.lines().count(), 9);
    }

    #[test]
    fn exit_codes_read_as_words() {
        assert_eq!(exit_code(3), "3");
        assert_eq!(exit_code(0xc000_0005), "0xC0000005 (access violation)");
        assert_eq!(exit_code(0xc012_3456), "0xC0123456");
        assert!(is_crash(101) && is_crash(0xc000_0005) && !is_crash(1));
    }

    #[test]
    fn fresh_folders_never_reuse_a_name() {
        let parent = std::env::temp_dir().join(format!("winstage-fresh-{}", std::process::id()));
        let first = fresh_folder(&parent).unwrap();
        let second = fresh_folder(&parent).unwrap();
        assert_ne!(first, second);
        for folder in [first, second, parent] {
            fs::remove_dir(folder).unwrap();
        }
    }
}
