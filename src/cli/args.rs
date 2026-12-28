use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    str::FromStr,
    time::Duration,
};

use winstage::{Action, CheckOptions, Result, Step};

use super::{error, os, text};
use crate::checks::{Check, Task, kept};
use crate::session::{client::Open, find_app};

const HELP: &str = include_str!("help.txt");
const COMMANDS: &str = include_str!("help-commands.txt");

pub struct Request {
    pub command: Command,
    pub json: bool,
}

pub enum Command {
    Print(String),
    Open(Open),
    Look(LookRequest),
    Do(DoRequest),
    Expect(DoRequest),
    Keep(KeepRequest),
    Looks(LooksRequest),
    Close(CloseRequest),
    Sessions,
    Mcp,
    Run(RunOptions),
    Flicker(FlickerRequest),
    Frames(FramesRequest),
}

pub struct LookRequest {
    pub session: Option<String>,
    pub find: Option<String>,
    pub all: bool,
}

pub struct DoRequest {
    pub session: Option<String>,
    pub steps: Vec<Task>,
}

pub struct KeepRequest {
    pub session: Option<String>,
    pub name: String,
}

pub struct LooksRequest {
    pub session: Option<String>,
    pub steps: Vec<Task>,
    /// Empty for the usual ones.
    pub sizes: Vec<[u32; 2]>,
}

pub struct CloseRequest {
    pub names: Vec<String>,
    pub all: bool,
}

pub struct RunOptions {
    pub steps: Vec<Task>,
    pub record: bool,
    pub flicker: Option<CheckOptions>,
    pub out: Option<PathBuf>,
    pub timeout: Duration,
    pub env: Vec<(OsString, OsString)>,
    pub app: PathBuf,
    pub args: Vec<OsString>,
}

pub struct FlickerRequest {
    pub recording: PathBuf,
    pub options: CheckOptions,
}

pub struct FramesRequest {
    pub recording: PathBuf,
    pub range: Range,
    pub full: bool,
    pub out: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Around(usize),
    Between(usize, usize),
}

const NAMES: &str =
    "open, look, do, expect, keep, looks, close, sessions, run, mcp, flicker or frames";

/// Whether errors are to be JSON, too. What comes after the app is for the app.
pub fn wants_json() -> bool {
    let mut args = std::env::args_os().skip(1).take_while(|arg| arg != "--");
    args.any(|arg| arg == "--json")
}

pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Request> {
    let mut args = Args {
        rest: args.collect::<Vec<_>>().into_iter(),
        value: None,
        json: false,
    };
    let command = args.rest.next().map(text).unwrap_or_default();
    let print = |text: String| {
        Ok(Request {
            command: Command::Print(text),
            json: false,
        })
    };
    match command.as_str() {
        "" | "-h" | "--help" | "help" => return print(HELP.into()),
        "-V" | "--version" => return print(format!("winstage {}\n", env!("CARGO_PKG_VERSION"))),
        _ => {}
    }
    let about = help_for(&command)
        .ok_or_else(|| error(format!("no command {command:?}. Use {NAMES}. See winstage")))?;
    // Help wins over missing arguments, but an app may have its own --help.
    let rest = args.rest.as_slice().iter();
    let own = match command.as_str() {
        "open" => 1,
        _ => rest.clone().take_while(|arg| *arg != "--").count(),
    };
    if rest.take(own).any(|arg| arg == "--help" || arg == "-h") {
        return print(about);
    }
    let command = match command.as_str() {
        "open" => Command::Open(open(&mut args)?),
        "look" => Command::Look(look(&mut args)?),
        "do" => Command::Do(steps_to_do(&mut args)?),
        "expect" => Command::Expect(expect(&mut args)?),
        "keep" => Command::Keep(keep(&mut args)?),
        "looks" => Command::Looks(looks(&mut args)?),
        "close" => Command::Close(close(&mut args)?),
        "sessions" | "mcp" => {
            if let Some(arg) = args.next()? {
                return Err(unknown(&text(arg), &command));
            }
            match command.as_str() {
                "mcp" => Command::Mcp,
                _ => Command::Sessions,
            }
        }
        "run" => Command::Run(run(&mut args)?),
        "flicker" => Command::Flicker(flicker(&mut args)?),
        _ => Command::Frames(frames(&mut args)?),
    };
    Ok(Request {
        command,
        json: args.json,
    })
}

/// The part of the help that begins with this command.
fn help_for(command: &str) -> Option<String> {
    let usage = |part: &&str| {
        let line = part.trim_start().strip_prefix("winstage ");
        line.and_then(|line| line.split_whitespace().next()) == Some(command)
    };
    // A checkout may have CRLF.
    let all = COMMANDS.replace('\r', "");
    let part = all.split("\n\n").find(usage)?;
    Some(format!("{}\n", part.trim_end()))
}

struct Args {
    rest: std::vec::IntoIter<OsString>,
    /// The value of an option given as --name=value.
    value: Option<OsString>,
    /// `--json` was among them.
    json: bool,
}

impl Args {
    fn next(&mut self) -> Result<Option<OsString>> {
        if let Some(value) = &self.value {
            return Err(error(format!("unexpected value {value:?}")));
        }
        let Some(arg) = self.rest.next() else {
            return Ok(None);
        };
        if arg == "--json" {
            self.json = true;
            return self.next();
        }
        if let Some((name, value)) = arg.to_str().and_then(|arg| arg.split_once('='))
            && name.starts_with("--")
        {
            self.value = Some(os(value));
            return Ok(Some(os(name)));
        }
        Ok(Some(arg))
    }

    fn value(&mut self, name: &str) -> Result<OsString> {
        if let Some(value) = self.value.take() {
            return Ok(value);
        }
        self.rest
            .next()
            .filter(|value| !value.as_encoded_bytes().starts_with(b"--"))
            .ok_or_else(|| error(format!("{name} needs a value")))
    }

    fn text(&mut self, name: &str) -> Result<String> {
        self.value(name)?
            .into_string()
            .map_err(|value| error(format!("{name} {value:?} is not valid Unicode")))
    }

    fn number<T: FromStr>(&mut self, name: &str) -> Result<T> {
        let value = self.text(name)?;
        value
            .parse()
            .map_err(|_| error(format!("{name} needs a whole number, not {value:?}")))
    }
}

fn open(args: &mut Args) -> Result<Open> {
    let mut open = Open {
        app: PathBuf::new(),
        args: Vec::new(),
        name: None,
        idle: Duration::from_secs(600),
        wait: Duration::from_secs(20),
        env: Vec::new(),
        owned: false,
    };
    loop {
        let Some(mut arg) = args.next()? else {
            return Err(error(
                "no app given, for example: winstage open target\\debug\\app.exe",
            ));
        };
        let name = text(&arg);
        match name.as_str() {
            "-s" => open.name = Some(session(args)?),
            "--env" => open.env.push(variable(args)?),
            "--wait" => open.wait = time(args, &name, "seconds", 1.0)?,
            "--idle" => open.idle = time(args, &name, "minutes", 60.0)?,
            "--" => {}
            _ if name.starts_with('-') => return Err(unknown(&name, "open")),
            _ => {
                if let Some(value) = args.value.take() {
                    arg.push("=");
                    arg.push(value);
                }
                open.app = find_app(&arg)?;
                open.args = args.rest.by_ref().collect();
                return Ok(open);
            }
        }
    }
}

fn session(args: &mut Args) -> Result<String> {
    session_name(args.text("-s")?)
}

pub fn session_name(name: String) -> Result<String> {
    // It becomes part of a pipe's name and of a folder's.
    let fits = name == crate::session::client::short_name(&name);
    fits.then_some(name.clone()).ok_or_else(|| {
        error(format!(
            "a session cannot be called {name:?}. Use up to 40 small letters, digits and -"
        ))
    })
}

fn look(args: &mut Args) -> Result<LookRequest> {
    let mut request = LookRequest {
        session: None,
        find: None,
        all: false,
    };
    while let Some(arg) = args.next()? {
        let name = text(arg);
        match name.as_str() {
            "-s" => request.session = Some(session(args)?),
            "--all" => request.all = true,
            _ if name.starts_with('-') => return Err(unknown(&name, "look")),
            _ if request.find.is_some() => {
                return Err(error(format!(
                    "unexpected {name:?}. Give one text, in quotes if it has spaces"
                )));
            }
            _ => request.find = Some(name),
        }
    }
    Ok(request)
}

fn steps_to_do(args: &mut Args) -> Result<DoRequest> {
    let mut request = DoRequest {
        session: None,
        steps: Vec::new(),
    };
    while let Some(arg) = args.next()? {
        let name = text(arg);
        match name.as_str() {
            "-s" => request.session = Some(session(args)?),
            _ if name.starts_with('-') => return Err(unknown(&name, "do")),
            _ => request.steps.push(parse_step(&name, "")?),
        }
    }
    if request.steps.is_empty() {
        return Err(error(
            "say what to do, for example: winstage do click:save. To only look: winstage look",
        ));
    }
    check_picture_names(&request.steps)?;
    Ok(request)
}

fn expect(args: &mut Args) -> Result<DoRequest> {
    let mut request = DoRequest {
        session: None,
        steps: Vec::new(),
    };
    while let Some(arg) = args.next()? {
        let name = text(arg);
        match name.as_str() {
            "-s" => request.session = Some(session(args)?),
            _ if name.starts_with('-') => return Err(unknown(&name, "expect")),
            _ => match parse_step(&name, "")? {
                Task::Step(step) => {
                    return Err(error(format!(
                        "{step} is a step, not a check. Do and check in one: winstage do {step} text:TEXT"
                    )));
                }
                check => request.steps.push(check),
            },
        }
    }
    if request.steps.is_empty() {
        return Err(error(
            "say what must be true, for example: winstage expect text:Saved",
        ));
    }
    Ok(request)
}

fn keep(args: &mut Args) -> Result<KeepRequest> {
    let mut in_session = None;
    let mut picture = None;
    while let Some(arg) = args.next()? {
        let name = text(arg);
        match name.as_str() {
            "-s" => in_session = Some(session(args)?),
            _ if name.starts_with('-') => return Err(unknown(&name, "keep")),
            _ if picture.is_some() => {
                return Err(error(format!("unexpected {name:?}. Give one name")));
            }
            _ => {
                kept::check_name(&name)?;
                picture = Some(name);
            }
        }
    }
    let example = "give the picture a name, for example: winstage keep main";
    Ok(KeepRequest {
        session: in_session,
        name: picture.ok_or_else(|| error(example))?,
    })
}

fn looks(args: &mut Args) -> Result<LooksRequest> {
    let mut request = LooksRequest {
        session: None,
        steps: Vec::new(),
        sizes: Vec::new(),
    };
    while let Some(arg) = args.next()? {
        let name = text(arg);
        match name.as_str() {
            "-s" => request.session = Some(session(args)?),
            "--sizes" => request.sizes = sizes(&args.text(&name)?)?,
            _ if name.starts_with('-') => return Err(unknown(&name, "looks")),
            _ => match parse_step(&name, "")? {
                Task::Step(
                    Step::Picture(_) | Step::Action(Action::Resize { .. } | Action::Theme { .. }),
                ) => {
                    return Err(error(format!(
                        "{name} does not go with looks, which sets size and theme itself and takes one picture of each"
                    )));
                }
                step => request.steps.push(step),
            },
        }
    }
    Ok(request)
}

pub fn sizes(text: &str) -> Result<Vec<[u32; 2]>> {
    const MOST: usize = 8;
    let side = |side: &str| {
        side.trim()
            .parse()
            .ok()
            .filter(|side| (1..=10_000).contains(side))
    };
    let one = |size: &str| {
        let (width, height) = size.split_once('x')?;
        Some([side(width)?, side(height)?])
    };
    let sizes: Option<Vec<_>> = text.split(',').map(one).collect();
    sizes.filter(|sizes| sizes.len() <= MOST).ok_or_else(|| {
        error(format!(
            "--sizes needs up to {MOST} sizes such as 480x360,1200x800, not {text:?}"
        ))
    })
}

fn close(args: &mut Args) -> Result<CloseRequest> {
    let mut request = CloseRequest {
        names: Vec::new(),
        all: false,
    };
    while let Some(arg) = args.next()? {
        let name = text(arg);
        match name.as_str() {
            "-s" => request.names.push(session(args)?),
            "--all" => request.all = true,
            _ if name.starts_with('-') => return Err(unknown(&name, "close")),
            _ => request.names.push(name),
        }
    }
    Ok(request)
}

fn variable(args: &mut Args) -> Result<(OsString, OsString)> {
    variable_from(&args.text("--env")?)
}

pub fn variable_from(value: &str) -> Result<(OsString, OsString)> {
    let (key, value) = value
        .split_once('=')
        .filter(|(key, _)| !key.is_empty())
        .ok_or_else(|| error(format!("--env needs NAME=VALUE, not {value:?}")))?;
    if key.to_ascii_uppercase().starts_with("WINSTAGE_") {
        return Err(error(format!("{key} is set by winstage itself")));
    }
    Ok((os(key), os(value)))
}

/// A time of up to a week.
fn time(args: &mut Args, name: &str, unit: &str, seconds: f64) -> Result<Duration> {
    let value = args.text(name)?;
    value
        .parse()
        .ok()
        .and_then(|number: f64| Duration::try_from_secs_f64(number * seconds).ok())
        .filter(|time| !time.is_zero() && time.as_secs() <= 7 * 24 * 3600)
        .ok_or_else(|| {
            error(format!(
                "{name} needs a number of {unit} above 0 and up to a week, not {value:?}"
            ))
        })
}

fn run(args: &mut Args) -> Result<RunOptions> {
    let mut steps = Vec::new();
    let mut record = false;
    let mut flicker = None;
    let mut out = None;
    let mut timeout = Duration::from_secs(60);
    let mut env = Vec::new();
    let app = loop {
        let Some(arg) = args.next()? else {
            return Err(error(
                "no app given. End with -- and the app, for example: winstage run click:save -- target\\debug\\app.exe",
            ));
        };
        let name = text(&arg);
        match name.as_str() {
            "--" => {
                let app = args.rest.next();
                break find_app(&app.ok_or_else(|| error("no app given after --"))?)?;
            }
            "--steps" => {
                let path = PathBuf::from(args.value(&name)?);
                let script = std::fs::read_to_string(&path).map_err(|cause| {
                    error(format!(
                        "cannot read steps from {}: {cause}",
                        path.display()
                    ))
                })?;
                steps.extend(parse_script(&script, &path.display().to_string())?);
            }
            "--timeout" => timeout = time(args, &name, "seconds", 1.0)?,
            "--env" => env.push(variable(args)?),
            "--out" => out = Some(PathBuf::from(args.value(&name)?)),
            "--record" => record = true,
            "--flicker" => {
                flicker.get_or_insert_with(CheckOptions::default);
            }
            _ if flicker_option(args, &name, &mut flicker)? => {}
            _ if name.starts_with('-') => return Err(unknown(&name, "run")),
            _ if name.parse::<Check>().is_ok()
                || name.contains(':') && !arg.as_encoded_bytes().contains(&b'\\') =>
            {
                steps.push(parse_step(&name, "")?);
            }
            _ => {
                return Err(error(format!(
                    "{name:?} is no step. Put -- before the app and its arguments"
                )));
            }
        }
    };
    let waits: Duration = steps
        .iter()
        .map(|step| match step {
            Task::Step(Step::Wait(time)) => *time,
            _ => Duration::ZERO,
        })
        .fold(Duration::ZERO, Duration::saturating_add);
    if waits >= timeout {
        return Err(error(format!(
            "the steps wait for {} s in total, but the app is ended after {} s. Raise --timeout",
            waits.as_secs_f64(),
            timeout.as_secs_f64()
        )));
    }
    check_picture_names(&steps)?;
    Ok(RunOptions {
        steps,
        record: record || flicker.is_some(),
        flicker,
        out,
        timeout,
        env,
        app,
        args: args.rest.by_ref().collect(),
    })
}

pub fn check_picture_names(steps: &[Task]) -> Result<()> {
    let mut pictures = Vec::new();
    for step in steps {
        if let Task::Step(Step::Picture(name)) = step {
            // File names that differ only in case are one file.
            let name = text(name).to_lowercase();
            if name.ends_with(".png") {
                return Err(error(format!("{step}: leave out .png, it is added")));
            }
            if name.bytes().all(|letter| letter.is_ascii_digit()) {
                return Err(error(format!(
                    "{step}: use a name with a letter. winstage numbers its own pictures"
                )));
            }
            if pictures.contains(&name) {
                return Err(error(format!(
                    "{step} is used twice. Give each picture its own name"
                )));
            }
            pictures.push(name);
        }
    }
    Ok(())
}

pub fn parse_step(step: &str, place: &str) -> Result<Task> {
    step.parse().map_err(|cause| {
        error(format!(
            "{place}{step:?}: {cause}. Steps look like click:ID or type:TEXT, checks like text:TEXT. See winstage"
        ))
    })
}

fn parse_script(script: &str, place: &str) -> Result<Vec<Task>> {
    script
        .trim_start_matches('\u{feff}')
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|(index, line)| parse_step(line, &format!("{place} line {}: ", index + 1)))
        .collect()
}

fn flicker(args: &mut Args) -> Result<FlickerRequest> {
    let mut recording = None;
    let mut options = None;
    while let Some(arg) = args.next()? {
        let name = text(&arg);
        if flicker_option(args, &name, &mut options)? {
            continue;
        }
        positional(&arg, &mut recording, "flicker")?;
    }
    Ok(FlickerRequest {
        recording: recording.ok_or_else(|| {
            error("no recording given. winstage run --record makes one: flicker OUT\\recording.wsr")
        })?,
        options: options.unwrap_or_default(),
    })
}

fn frames(args: &mut Args) -> Result<FramesRequest> {
    let mut recording = None;
    let (mut around, mut from, mut to) = (None, None, None);
    let mut full = false;
    let mut out = None;
    while let Some(arg) = args.next()? {
        let name = text(&arg);
        match name.as_str() {
            "--around" => around = Some(args.number(&name)?),
            "--from" => from = Some(args.number(&name)?),
            "--to" => to = Some(args.number(&name)?),
            "--full" => full = true,
            "--out" => {
                let path = PathBuf::from(args.value(&name)?);
                if !path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
                {
                    return Err(error("--out needs a file name ending in .png"));
                }
                out = Some(path);
            }
            _ => positional(&arg, &mut recording, "frames")?,
        }
    }
    let range = match (around, from, to) {
        (Some(index), None, None) => Range::Around(index),
        (None, Some(from), Some(to)) if from <= to => Range::Between(from, to),
        (None, Some(_), Some(_)) => return Err(error("--from must not be after --to")),
        _ => return Err(error("choose frames with --around N, or --from N --to N")),
    };
    Ok(FramesRequest {
        recording: recording.ok_or_else(|| error("no recording given"))?,
        range,
        full,
        out,
    })
}

/// Reads one option of the flicker check. The first one turns it on.
fn flicker_option(args: &mut Args, name: &str, options: &mut Option<CheckOptions>) -> Result<bool> {
    let names = [
        "--max-frames",
        "--max-ms",
        "--min-pixels",
        "--tolerance",
        "--ignore",
    ];
    if !names.contains(&name) {
        return Ok(false);
    }
    let options = options.get_or_insert_with(CheckOptions::default);
    match name {
        "--max-frames" => {
            options.max_frames = args.number(name)?;
            if options.max_frames == 0 {
                return Err(error("--max-frames must be at least 1"));
            }
        }
        "--max-ms" => {
            let ms: u64 = args.number(name)?;
            if ms == 0 {
                return Err(error("--max-ms must be at least 1"));
            }
            options.max_time = Duration::from_millis(ms);
        }
        "--min-pixels" => options.min_pixels = args.number(name)?,
        "--tolerance" => options.tolerance = args.number(name)?,
        _ => {
            let value = args.text(name)?;
            let numbers: Option<Vec<i32>> = value
                .split(',')
                .map(|number| number.trim().parse().ok())
                .collect();
            let area = numbers
                .and_then(|numbers| <[i32; 4]>::try_from(numbers).ok())
                .filter(|&[_, _, width, height]| width > 0 && height > 0)
                .ok_or_else(|| {
                    error(format!(
                        "--ignore needs X,Y,W,H in whole pixels, not {value:?}"
                    ))
                })?;
            options.ignore.push(area);
        }
    }
    Ok(true)
}

fn positional(arg: &OsStr, slot: &mut Option<PathBuf>, command: &str) -> Result<()> {
    if arg.as_encoded_bytes().starts_with(b"-") {
        return Err(unknown(&text(arg), command));
    }
    if slot.is_some() {
        return Err(error(format!("unexpected {arg:?}. Give one recording")));
    }
    *slot = Some(arg.into());
    Ok(())
}

fn unknown(name: &str, command: &str) -> Box<dyn std::error::Error + Send + Sync> {
    error(format!(
        "winstage {command} has no option {name:?}. See winstage {command} --help"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_all(args: &[&str]) -> Result<Command> {
        parse(args.iter().map(|arg| os(arg))).map(|request| request.command)
    }

    fn message(args: &[&str]) -> String {
        match parse_all(args) {
            Ok(_) => panic!("{args:?} was accepted"),
            Err(error) => error.to_string(),
        }
    }

    fn run_options(args: &[&str]) -> RunOptions {
        match parse_all(args) {
            Ok(Command::Run(options)) => options,
            Ok(_) => panic!("not a run"),
            Err(error) => panic!("{error}"),
        }
    }

    #[test]
    fn run_keeps_step_order_and_app_arguments() {
        let run = run_options(&[
            "run",
            "click:a=b",
            "type:--x=1",
            "--env",
            "A=b=c",
            "--env=EMPTY=",
            "--timeout",
            "2.5",
            "--",
            "cmd",
            "--step",
            "--help",
            "",
        ]);
        let steps: Vec<_> = run.steps.iter().map(ToString::to_string).collect();
        assert_eq!(steps, ["click:a=b", "type:--x=1"]);
        assert_eq!(run.args, ["--step", "--help", ""]);
        assert_eq!(run.env, [(os("A"), os("b=c")), (os("EMPTY"), os(""))]);
        assert_eq!(run.timeout, Duration::from_millis(2500));
        assert!(!run.record && run.flicker.is_none());
    }

    #[test]
    fn checks_stand_among_the_steps_everywhere() {
        let words = [
            "click:a",
            "text:Saved: 3",
            "wait-for:no-text:x",
            "running",
            "no-hints",
        ];
        let told = |steps: Vec<Task>| steps.iter().map(ToString::to_string).collect::<Vec<_>>();
        let run = run_options(&[&["run"], &words[..], &["--", "cmd"]].concat());
        assert_eq!(told(run.steps), words);
        let Ok(Command::Do(done)) = parse_all(&[&["do"], &words[..]].concat()) else {
            panic!("not a do")
        };
        assert_eq!(told(done.steps), words);
        let Ok(Command::Looks(looks)) =
            parse_all(&["looks", "click:a", "text:b", "--sizes", "480x360,1200x800"])
        else {
            panic!("not looks")
        };
        assert_eq!(told(looks.steps), ["click:a", "text:b"]);
        assert_eq!(looks.sizes, [[480, 360], [1200, 800]]);
    }

    #[test]
    fn open_leaves_everything_after_the_app_to_it() {
        let args = ["open", "-s", "me", "--idle", "0.5", "cmd", "--json", "-s"];
        let request = parse(args.iter().map(|arg| os(arg))).unwrap();
        let Command::Open(open) = request.command else {
            panic!("not an open")
        };
        assert!(!request.json);
        assert_eq!(open.args, ["--json", "-s"]);
        assert_eq!(open.name.as_deref(), Some("me"));
        assert_eq!(open.idle, Duration::from_secs(30));
    }

    #[test]
    fn a_look_for_flickers_records() {
        assert!(run_options(&["run", "--flicker", "--", "cmd"]).record);
        let run = run_options(&["run", "--ignore", "-5,0,10,20", "--", "cmd"]);
        assert!(run.record);
        assert_eq!(run.flicker.unwrap().ignore, [[-5, 0, 10, 20]]);
    }

    #[test]
    fn scripts_skip_comments_and_name_the_line() {
        let steps = parse_script("\u{feff}# open\r\nclick:a\r\n\r\ntype:# x \r\n", "s").unwrap();
        let steps: Vec<_> = steps.iter().map(ToString::to_string).collect();
        assert_eq!(steps, ["click:a", "type:# x "]);
        let error = parse_script("click:a\n\nclik:b", "s.txt").unwrap_err();
        assert!(error.to_string().starts_with("s.txt line 3"), "{error}");
    }

    #[test]
    fn errors_say_what_to_do() {
        for (args, expected) in [
            (&["rnu"][..], "no command \"rnu\". Use open, look"),
            (&["open"], "winstage open target"),
            (&["open", "missing.exe"], "Build it first"),
            (&["open", "--stpe", "cmd"], "winstage open --help"),
            (&["open", "-s", "A b", "cmd"], "small letters"),
            (&["look", "a", "b"], "in quotes"),
            (&["do"], "winstage do click:save"),
            (&["do", "jump:a"], "neither a step nor a check"),
            (&["do", "text:"], "after the colon"),
            (&["expect"], "winstage expect text:Saved"),
            (&["expect", "click:a"], "winstage do click:a text:TEXT"),
            (&["expect", "value:a"], "value:ID=TEXT"),
            (&["keep"], "winstage keep main"),
            (&["keep", "a.png"], "leave out .png"),
            (&["keep", "a", "b"], "Give one name"),
            (&["looks", "resize:1x1"], "does not go with looks"),
            (&["looks", "--sizes", "1x"], "480x360,1200x800"),
            (&["looks", "--sizes", "0x5"], "480x360,1200x800"),
            (&["do", "--all"], "winstage do --help"),
            (&["sessions", "x"], "winstage sessions --help"),
            (&["run"], "End with -- and the app"),
            (&["run", "--"], "no app given after --"),
            (&["run", "app.exe"], "Put -- before the app"),
            (&["run", r"C:\app.exe"], "Put -- before the app"),
            (&["run", "--stpe", "x", "--", "a"], "no option \"--stpe\""),
            (&["run", "--steps", "--", "a"], "--steps needs a value"),
            (&["run", "--record=yes", "--", "a"], "unexpected value"),
            (&["run", "--timeout", "0", "--", "a"], "above 0"),
            (&["run", "--timeout", "NaN", "--", "a"], "above 0"),
            (&["run", "--env", "=x", "--", "a"], "NAME=VALUE"),
            (
                &["run", "--env", "winstage_pipe=x", "--", "a"],
                "set by winstage",
            ),
            (
                &["run", "--timeout", "1", "wait:1000", "--", "cmd"],
                "Raise --timeout",
            ),
            (&["do", "picture:a", "picture:A"], "twice"),
            (&["run", "picture:a.png", "--", "cmd"], "leave out .png"),
            (&["do", "picture:1"], "a name with a letter"),
            (&["flicker"], "no recording"),
            (&["flicker", "a", "b"], "one recording"),
            (&["flicker", "a", "--ignore", "1,2,3"], "X,Y,W,H"),
            (&["flicker", "a", "--tolerance", "256"], "whole number"),
            (&["flicker", "a", "--max-frames", "0"], "at least 1"),
            (&["flicker", "a", "--max-ms", "0"], "at least 1"),
            (&["flicker", "a", "--max-ms", "1.5"], "whole number"),
            (&["frames", "a"], "--around N"),
            (&["frames", "a", "--around", "1", "--to", "2"], "--around N"),
            (&["frames", "a", "--from", "3", "--to", "2"], "not be after"),
            (&["frames", "a", "--around", "1", "--out", "x.jpg"], ".png"),
        ] {
            let message = message(args);
            assert!(message.contains(expected), "{args:?}: {message}");
        }
    }

    #[test]
    fn help_fits_on_a_screen_and_every_command_has_its_own() {
        for text in [HELP, COMMANDS] {
            assert!(text.lines().all(|line| line.len() <= 86));
        }
        assert!(HELP.lines().count() <= 42);
        let printed = |args: &[&str]| match parse_all(args) {
            Ok(Command::Print(text)) => text,
            _ => panic!("{args:?} is no help"),
        };
        for args in [&[][..], &["--help"], &["help"]] {
            assert_eq!(printed(args), HELP);
        }
        for command in NAMES
            .split([',', ' '])
            .filter(|name| !["", "or"].contains(name))
        {
            let help = printed(&[command, "--help"]);
            assert!(help.starts_with(&format!("winstage {command}")), "{help}");
            assert_eq!(help.matches("\nwinstage ").count(), 0);
        }
        assert_eq!(
            run_options(&["run", "--", "cmd", "--help"]).args,
            ["--help"]
        );
    }
}
