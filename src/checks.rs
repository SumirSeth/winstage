//! Checks: what an app must show, asked by an agent or a script.
//!
//! A check looks at the app from the side of the person using it: texts,
//! controls, windows and pictures. One that is not true yet gets a little
//! time, and one that fails says what is there instead.

use std::{
    fmt::{self, Display, Formatter},
    path::{Path, PathBuf},
    str::FromStr,
    time::{Duration, Instant},
};

use serde_json::{Map, Value, json};
use winstage::{Control, Result, Step};

use crate::{
    session::{App, Trouble, resolve},
    way::{Shot, Window},
};

pub mod compare;
pub mod hints;
pub mod kept;
pub mod near;

/// How long a check may take to become true. The app has come to rest by the
/// time it is asked, so this is for what an app does after that: a file being
/// saved, an answer from a server. More would make each wrong check slow.
pub const PATIENCE: Duration = Duration::from_secs(2);
/// For `wait-for`, which says that it may take long.
pub const LONG_PATIENCE: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(40);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    Text(String),
    NoText(String),
    Control(String),
    Enabled(String),
    Disabled(String),
    Checked(String),
    Unchecked(String),
    Selected(String),
    Focused(String),
    Value(String, String),
    Window(String),
    /// Looks like the kept picture of this name.
    Same(String),
    Running,
    Exited(u32),
    NoHints,
}

impl FromStr for Check {
    type Err = Box<dyn std::error::Error + Send + Sync>;

    fn from_str(check: &str) -> Result<Self> {
        match check {
            "running" => return Ok(Self::Running),
            "no-hints" => return Ok(Self::NoHints),
            _ => {}
        }
        let (kind, value) = check.split_once(':').unwrap_or((check, ""));
        let make: fn(String) -> Self = match kind {
            "text" => Self::Text,
            "no-text" => Self::NoText,
            "control" => Self::Control,
            "enabled" => Self::Enabled,
            "disabled" => Self::Disabled,
            "checked" => Self::Checked,
            "unchecked" => Self::Unchecked,
            "selected" => Self::Selected,
            "focused" => Self::Focused,
            "window" => Self::Window,
            "same" => {
                kept::check_name(value)?;
                Self::Same
            }
            "value" => {
                let (id, text) = value
                    .split_once('=')
                    .filter(|(id, _)| !id.is_empty())
                    .ok_or("a value check looks like value:ID=TEXT")?;
                return Ok(Self::Value(id.into(), text.into()));
            }
            "exited" => {
                let code = value.parse::<i64>().ok();
                let code =
                    code.filter(|code| (i64::from(i32::MIN)..=u32::MAX.into()).contains(code));
                return code
                    .map(|code| Self::Exited(code as u32))
                    .ok_or_else(|| "exited needs an exit code, such as exited:0".into());
            }
            _ => {
                return Err(format!(
                    "no check {check:?}. There are text:TEXT, no-text:TEXT, control:ID, enabled:ID, disabled:ID, checked:ID, unchecked:ID, selected:ID, focused:ID, value:ID=TEXT, window:TITLE, same:NAME, running, exited:CODE and no-hints"
                )
                .into());
            }
        };
        if value.trim().is_empty() {
            return Err(format!("{kind} needs something after the colon").into());
        }
        Ok(make(value.into()))
    }
}

impl Display for Check {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => write!(f, "text:{text}"),
            Self::NoText(text) => write!(f, "no-text:{text}"),
            Self::Control(id) => write!(f, "control:{id}"),
            Self::Enabled(id) => write!(f, "enabled:{id}"),
            Self::Disabled(id) => write!(f, "disabled:{id}"),
            Self::Checked(id) => write!(f, "checked:{id}"),
            Self::Unchecked(id) => write!(f, "unchecked:{id}"),
            Self::Selected(id) => write!(f, "selected:{id}"),
            Self::Focused(id) => write!(f, "focused:{id}"),
            Self::Value(id, text) => write!(f, "value:{id}={text}"),
            Self::Window(title) => write!(f, "window:{title}"),
            Self::Same(name) => write!(f, "same:{name}"),
            Self::Running => write!(f, "running"),
            Self::Exited(code) => write!(f, "exited:{code}"),
            Self::NoHints => write!(f, "no-hints"),
        }
    }
}

/// One thing to do or to check, in the order given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Task {
    Step(Step),
    Check(Check),
    WaitFor(Check),
}

impl FromStr for Task {
    type Err = Box<dyn std::error::Error + Send + Sync>;

    fn from_str(task: &str) -> Result<Self> {
        const STEPS: [&str; 13] = [
            "click",
            "double-click",
            "hover",
            "mouse-down",
            "focus",
            "type",
            "set",
            "key",
            "scroll",
            "resize",
            "theme",
            "wait",
            "picture",
        ];
        if task.contains(['\r', '\n', '\0']) {
            return Err("a step must fit on one line".into());
        }
        if let Some(check) = task.strip_prefix("wait-for:") {
            return Ok(Self::WaitFor(check.parse()?));
        }
        let kind = task.split(':').next().unwrap_or_default();
        // The step says what it is called now.
        if STEPS.contains(&kind) || kind == "press" && task.contains(':') {
            return Ok(Self::Step(task.parse()?));
        }
        let check = task.parse::<Check>().map(Self::Check);
        check.map_err(|cause| match cause.to_string() {
            cause if cause.starts_with("no check") => {
                format!("{task:?} is neither a step nor a check").into()
            }
            cause => cause.into(),
        })
    }
}

impl Display for Task {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Step(step) => write!(f, "{step}"),
            Self::Check(check) => write!(f, "{check}"),
            Self::WaitFor(check) => write!(f, "wait-for:{check}"),
        }
    }
}

impl Task {
    pub fn check(&self) -> Option<&Check> {
        match self {
            Self::Step(_) => None,
            Self::Check(check) | Self::WaitFor(check) => Some(check),
        }
    }
}

/// The checks at the start of `tasks`. They are asked together, about one
/// moment: all must be true at once, and all that fail are told.
pub fn leading(tasks: &[Task]) -> Vec<(&Check, bool)> {
    let mut checks = Vec::new();
    for task in tasks {
        match task {
            // It has to be over before the next one begins.
            Task::WaitFor(check) if checks.is_empty() => return vec![(check, true)],
            Task::Check(check) => checks.push((check, false)),
            _ => break,
        }
    }
    checks
}

/// Why a check failed, and a picture that shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Miss {
    pub why: String,
    pub picture: Option<PathBuf>,
}

impl Miss {
    fn new(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            picture: None,
        }
    }
}

pub type Verdict = std::result::Result<(), Miss>;

/// What a check can ask about, read once for all of them.
#[derive(Default)]
struct Scene {
    exited: Option<u32>,
    windows: Vec<Window>,
    controls: Vec<Control>,
    /// Why there may be others.
    gaps: Option<&'static str>,
    shot: Option<Shot>,
}

/// Where kept pictures are, and where to put one that shows a difference.
pub struct Places<'a> {
    pub kept: &'a Path,
    pub out: &'a Path,
}

/// Asks until all are true, or the time is up. Gives one result for each.
/// Fails only for harm to the user's desktop, which is no matter of checks.
/// `exited` is the exit code once the app has ended, before or meanwhile.
pub fn ask(
    app: &mut App,
    checks: &[(&Check, bool)],
    exited: &mut Option<u32>,
    places: &Places,
) -> std::result::Result<Vec<Verdict>, Trouble> {
    let long = checks.iter().any(|(_, long)| *long);
    let patience = if long { LONG_PATIENCE } else { PATIENCE };
    let start = Instant::now();
    loop {
        let read = match *exited {
            Some(_) => Ok(Scene::default()),
            None => read(app, checks),
        };
        let scene = match read {
            Ok(scene) => scene,
            Err(Trouble::Exited(code)) => {
                *exited = Some(code);
                continue;
            }
            Err(harm @ Trouble::Harm(_)) => return Err(harm),
            // Hidden or hung. It may come back.
            Err(Trouble::Failed(cause)) if start.elapsed() >= patience => {
                return Ok(checks.iter().map(|_| Err(Miss::new(&cause))).collect());
            }
            Err(Trouble::Failed(_)) => {
                std::thread::sleep(POLL);
                continue;
            }
        };
        let scene = Scene {
            exited: *exited,
            ..scene
        };
        let verdicts: Vec<_> = checks
            .iter()
            .map(|(check, _)| judge(check, &scene, places.kept))
            .collect();
        let waited = start.elapsed();
        let over = exited.is_some() || waited >= patience;
        if over || verdicts.iter().all(|verdict| verdict.is_ok()) {
            let told = checks.iter().zip(verdicts);
            return Ok(told
                .map(|((check, _), verdict)| {
                    verdict.map_err(|miss| tell(check, &scene, miss, waited, places))
                })
                .collect());
        }
        std::thread::sleep(POLL);
    }
}

fn read(app: &mut App, checks: &[(&Check, bool)]) -> std::result::Result<Scene, Trouble> {
    let any = |needs: fn(&Check) -> bool| checks.iter().any(|(check, _)| needs(check));
    let mut scene = Scene::default();
    if let Some(trouble) = app.ended(false) {
        return Err(trouble);
    }
    // An app that is only asked whether it runs may have no window.
    if any(|check| !matches!(check, Check::Running | Check::Exited(_))) {
        scene.windows = app.windows()?;
        if any(|check| !matches!(check, Check::Window(_))) {
            scene.controls = app.controls()?;
            scene.gaps = app.gaps(&scene.controls);
        }
    }
    if any(|check| matches!(check, Check::Same(_) | Check::NoHints)) {
        scene.shot = Some(app.picture(None)?);
    }
    Ok(scene)
}

/// The end of the sentence: how long was waited, and the picture.
fn tell(check: &Check, scene: &Scene, miss: Miss, waited: Duration, places: &Places) -> Miss {
    let mut miss = miss;
    if let (Check::Same(name), Some(shot)) = (check, &scene.shot)
        && let Ok(kept) = kept::load(places.kept, name)
    {
        miss.picture = compare::picture(&kept, &shot.frame, name, places.out).ok();
    }
    if waited >= PATIENCE {
        miss.why = format!("{} (waited {} s)", miss.why, waited.as_secs());
    }
    miss
}

/// What is not in an incomplete list may be there all the same.
fn judge(check: &Check, scene: &Scene, kept: &Path) -> Verdict {
    let verdict = judge_read(check, scene, kept);
    let Some(gaps) = scene.gaps else {
        return verdict;
    };
    let unsure = match check {
        Check::NoText(_) | Check::NoHints => verdict.is_ok(),
        Check::Text(_) => verdict.is_err(),
        Check::Control(id)
        | Check::Enabled(id)
        | Check::Disabled(id)
        | Check::Checked(id)
        | Check::Unchecked(id)
        | Check::Selected(id)
        | Check::Focused(id)
        | Check::Value(id, _) => {
            let found = resolve(&scene.controls, id);
            found.is_err_and(|cause| cause.to_string().starts_with("no control"))
        }
        Check::Window(_) | Check::Same(_) | Check::Running | Check::Exited(_) => false,
    };
    match unsure {
        true => Err(Miss::new(format!("could not tell, because {gaps}"))),
        false => verdict,
    }
}

fn judge_read(check: &Check, scene: &Scene, kept: &Path) -> Verdict {
    if let Some(code) = scene.exited {
        let code = crate::cli::exit_code(code);
        return match check {
            Check::Exited(wanted) if Some(*wanted) == scene.exited => Ok(()),
            Check::Exited(_) => Err(Miss::new(format!("the exit code was {code}"))),
            _ => Err(Miss::new(format!(
                "the app has ended, with exit code {code}"
            ))),
        };
    }
    let fail = |why: String| Err(Miss::new(why));
    match check {
        Check::Running => Ok(()),
        Check::Exited(_) => fail("the app still runs".into()),
        Check::Text(text) => {
            let texts = texts(scene);
            if texts.iter().any(|(_, shown)| shown.contains(text.as_str())) {
                return Ok(());
            }
            fail(near::in_texts(text, &texts))
        }
        Check::NoText(text) => {
            let texts = texts(scene);
            match texts
                .iter()
                .find(|(_, shown)| shown.contains(text.as_str()))
            {
                Some((owner, shown)) => fail(format!("{owner} shows {}", near::quoted(shown))),
                None => Ok(()),
            }
        }
        Check::Window(title) => {
            let titles: Vec<_> = scene.windows.iter().map(|window| &window.title).collect();
            if titles.iter().any(|shown| shown.contains(title.as_str())) {
                return Ok(());
            }
            let titles: Vec<_> = titles.iter().map(|title| near::quoted(title)).collect();
            fail(format!("the windows are {}", titles.join(", ")))
        }
        Check::Same(name) => {
            let shot = shot(scene)?;
            let kept = kept::load(kept, name).map_err(|cause| Miss::new(cause.to_string()))?;
            let outer = scene.windows.first();
            let outer = outer.map(|main| [main.bounds.width, main.bounds.height]);
            compare::judge(&kept, &shot.frame, &scene.controls, outer).map_err(|why| {
                // What is in front of it is not in the picture that is compared.
                Miss::new(match &scene.windows[..] {
                    [main, _, ..] => format!("{why}. Only the window {} is compared", main.name()),
                    _ => why,
                })
            })
        }
        Check::NoHints => {
            let hints = hints::find(&scene.controls, &scene.windows, scene.shot.as_ref());
            match hints.len() {
                0 => shot(scene)
                    .map(|_| ())
                    .map_err(|miss| Miss::new(format!("could not tell. {}", miss.why))),
                _ => {
                    let hints: Vec<_> = hints.iter().map(|hint| hint.text.as_str()).collect();
                    fail(hints.join("; "))
                }
            }
        }
        Check::Control(id)
        | Check::Enabled(id)
        | Check::Disabled(id)
        | Check::Checked(id)
        | Check::Unchecked(id)
        | Check::Selected(id)
        | Check::Focused(id)
        | Check::Value(id, _) => {
            let found =
                resolve(&scene.controls, id).map_err(|cause| Miss::new(cause.to_string()))?;
            let control = &scene.controls[found];
            of_control(check, control).map_err(|mut why| {
                if matches!(check, Check::Selected(_)) {
                    why.push_str(&selected_instead(&scene.controls, control));
                }
                if matches!(check, Check::Focused(_)) {
                    why = focused_instead(&scene.controls, control);
                }
                Miss::new(why)
            })
        }
    }
}

fn shot(scene: &Scene) -> std::result::Result<&Shot, Miss> {
    let shot = scene.shot.as_ref().ok_or_else(|| Miss::new("no picture"))?;
    match shot.trust.why_not_whole() {
        Some(problem) => Err(Miss::new(problem)),
        None => Ok(shot),
    }
}

fn of_control(check: &Check, control: &Control) -> std::result::Result<(), String> {
    let state = |name: &str| &control.state[name];
    let on = *state("checked") == true || is_selected(control);
    let but = |word: &str| Err(format!("{} is {word}", control.id));
    match check {
        Check::Enabled(_) if *state("enabled") == false => but("disabled"),
        Check::Disabled(_) if *state("enabled") != false => but("enabled"),
        Check::Checked(_) | Check::Unchecked(_) if !can_be_checked(control) => {
            let instead = match control.role.as_str() {
                "tab" | "listitem" | "treeitem" | "row" => format!(". Use selected:{}", control.id),
                _ => String::new(),
            };
            Err(format!(
                "{} is a {} and cannot be checked{instead}",
                control.id, control.role
            ))
        }
        Check::Checked(_) | Check::Unchecked(_) if *state("checked") == "mixed" => {
            but("neither checked nor unchecked")
        }
        Check::Checked(_) if !on => but("not checked"),
        Check::Unchecked(_) if on => but("checked"),
        Check::Selected(_) if control.role == "checkbox" => Err(format!(
            "{} is a checkbox. Use checked:{}",
            control.id, control.id
        )),
        Check::Selected(_) if !is_selected(control) => but("not selected"),
        Check::Focused(_) if *state("focused") != true => but("not focused"),
        Check::Value(_, wanted) => {
            let value = value_of(control);
            if value == *wanted {
                return Ok(());
            }
            Err(format!("{} has {}", control.id, near::quoted(&value)))
        }
        _ => Ok(()),
    }
}

/// A checkbox, a radio button, or anything else that is on or off.
fn can_be_checked(control: &Control) -> bool {
    ["checkbox", "radio", "switch", "toggle"].contains(&control.role.as_str())
        || !control.state["checked"].is_null()
}

/// Outside, a chosen radio button is `selected`. An app with the library may
/// call it `checked`.
fn is_selected(control: &Control) -> bool {
    control.state["selected"] == true
        || (control.role == "radio" && control.state["checked"] == true)
}

/// What of the same kind is selected, if that is short.
fn selected_instead(controls: &[Control], control: &Control) -> String {
    let selected: Vec<_> = controls
        .iter()
        .filter(|other| {
            other.role == control.role
                && other.state["window"] == control.state["window"]
                && is_selected(other)
        })
        .map(|other| format!("{} {}", other.id, near::quoted(&other.name)))
        .collect();
    match selected.len() {
        1..=3 => format!(". Selected: {}", selected.join(", ")),
        _ => String::new(),
    }
}

/// Many apps say nothing about it while they are out of sight. That is not the
/// same as another control that has it.
fn focused_instead(controls: &[Control], control: &Control) -> String {
    let focused = controls.iter().find(|one| one.state["focused"] == true);
    match focused {
        Some(other) => format!(
            "{} does not have the focus. {} {} has it",
            control.id, other.id, other.role
        ),
        None => format!(
            "could not tell whether {} has the focus: the app names no control that does",
            control.id
        ),
    }
}

/// What a person would say is in it.
fn value_of(control: &Control) -> String {
    match &control.state["value"] {
        Value::Null if control.state.is_object() || control.state.is_null() => control.name.clone(),
        Value::Null => plain(&control.state),
        value => plain(value),
    }
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Every text on show, and whose it is.
fn texts(scene: &Scene) -> Vec<(String, String)> {
    let mut texts = Vec::new();
    for control in &scene.controls {
        let mut add = |text: &str| {
            if !text.trim().is_empty() {
                texts.push((format!("{} {}", control.id, control.role), text.to_string()));
            }
        };
        add(&control.name);
        match &control.state["value"] {
            Value::Null => {}
            value => add(&plain(value)),
        }
    }
    for window in &scene.windows {
        if !window.title.trim().is_empty() {
            texts.push(("the title".into(), window.title.clone()));
        }
    }
    texts
}

/// Adds what came of the checks to an answer. False if one failed.
pub fn add_to(answer: &mut Map<String, Value>, checks: &[&Check], verdicts: Vec<Verdict>) -> bool {
    let mut fine = true;
    let mut add = |name: &str, value: Value| {
        let list = answer.entry(name).or_insert_with(|| json!([]));
        if let Some(list) = list.as_array_mut() {
            list.push(value);
        }
    };
    for (check, verdict) in checks.iter().zip(verdicts) {
        let mut told = json!({ "check": check.to_string(), "ok": verdict.is_ok() });
        if let Err(miss) = verdict {
            fine = false;
            add("problems", json!(format!("{check} failed: {}", miss.why)));
            told["problem"] = json!(miss.why);
            if let Some(picture) = miss.picture {
                told["picture"] = json!(picture.to_string_lossy());
            }
        }
        add("checks", told);
    }
    if !fine {
        answer.insert("ok".into(), false.into());
    }
    fine
}

/// The answer for an app that has ended, without asking it.
pub fn of_ended(session: &str, checks: &[Check], code: u32) -> Value {
    let mut answer = Map::new();
    answer.insert("session".into(), json!(session));
    answer.insert("ok".into(), true.into());
    let named: Vec<_> = checks.iter().collect();
    add_to(&mut answer, &named, judge_ended(checks, code));
    answer.into()
}

fn judge_ended(checks: &[Check], code: u32) -> Vec<Verdict> {
    let scene = Scene {
        exited: Some(code),
        ..Default::default()
    };
    let judge = |check| judge(check, &scene, Path::new(""));
    checks.iter().map(judge).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::way::Trust;
    use winstage::{Frame, Rect};

    fn scene() -> Scene {
        let at = Rect::new(0, 0, 10, 10);
        Scene {
            controls: vec![
                Control::new("status", "text", "Save failed", at),
                Control::new("undo", "button", "Undo", at).state(json!({ "enabled": false })),
                Control::new("wrap", "checkbox", "Wrap", at).state(json!({ "checked": true })),
                Control::new("big", "radio", "Big", at),
                Control::new("name", "edit", "Name", at)
                    .state(json!({ "value": "a=b", "focused": true })),
                Control::new("one", "listitem", "One", at),
                Control::new("two", "listitem", "Two", at).state(json!({ "selected": true })),
                Control::new("some", "checkbox", "Some", at).state(json!({ "checked": "mixed" })),
                Control::new("count", "button", "Count", at).state(3),
            ],
            windows: vec![Window {
                handle: 1,
                title: "Notes - new".into(),
                class: "notes".into(),
                bounds: at,
                foreground: true,
                enabled: true,
                behind: 0,
                owner: None,
            }],
            ..Default::default()
        }
    }

    fn ask(check: &str) -> String {
        let check: Check = check.parse().unwrap();
        match judge(&check, &scene(), Path::new("")) {
            Ok(()) => "ok".into(),
            Err(miss) => miss.why,
        }
    }

    #[test]
    fn checks_hold_or_say_what_is_there() {
        for check in [
            "text:failed",
            "text:Notes",
            "text:a=b",
            "no-text:Saved",
            "control:Undo",
            "disabled:undo",
            "enabled:wrap",
            "checked:wrap",
            "unchecked:big",
            "selected:two",
            "focused:name",
            "value:name=a=b",
            "value:count=3",
            "value:status=Save failed",
            "window:new",
            "running",
        ] {
            assert_eq!(ask(check), "ok", "{check}");
        }
        for (check, expected) in [
            ("text:Saved", "status text \"Save failed\""),
            ("text:save failed", "status text \"Save failed\""),
            ("no-text:failed", "status text shows \"Save failed\""),
            ("control:redo", "no control \"redo\""),
            ("enabled:undo", "undo is disabled"),
            ("disabled:wrap", "wrap is enabled"),
            ("checked:big", "big is not checked"),
            ("checked:undo", "undo is a button and cannot be checked"),
            ("unchecked:wrap", "wrap is checked"),
            ("checked:some", "some is neither checked nor unchecked"),
            ("unchecked:some", "some is neither checked nor unchecked"),
            (
                "checked:two",
                "two is a listitem and cannot be checked. Use selected:two",
            ),
            ("unchecked:one", "Use selected:one"),
            ("unchecked:undo", "undo is a button and cannot be checked"),
            ("selected:one", "one is not selected. Selected: two \"Two\""),
            ("selected:big", "big is not selected"),
            ("selected:wrap", "Use checked:wrap"),
            (
                "focused:undo",
                "undo does not have the focus. name edit has it",
            ),
            ("focused:redo", "no control \"redo\""),
            ("value:name=b", "name has \"a=b\""),
            ("window:Old", "the windows are \"Notes - new\""),
            ("exited:0", "still runs"),
        ] {
            let why = ask(check);
            assert!(why.contains(expected), "{check}: {why}");
            assert_eq!(why.lines().count(), 1);
        }
    }

    #[test]
    fn an_app_that_names_no_focus_is_not_called_wrong() {
        let mut scene = scene();
        scene.controls.remove(4);
        let miss = judge(&"focused:undo".parse().unwrap(), &scene, Path::new("")).unwrap_err();
        assert!(miss.why.starts_with("could not tell"), "{}", miss.why);
    }

    #[test]
    fn an_incomplete_list_proves_only_what_is_in_it() {
        let scene = Scene {
            gaps: Some("the list is incomplete"),
            ..scene()
        };
        let ask = |check: &str| {
            let verdict = judge(&check.parse().unwrap(), &scene, Path::new(""));
            verdict.map_or_else(|miss| miss.why, |()| "ok".into())
        };
        for check in ["text:failed", "control:undo", "checked:wrap", "window:new"] {
            assert_eq!(ask(check), "ok", "{check}");
        }
        for check in [
            "no-text:Saved",
            "text:Saved",
            "control:redo",
            "enabled:redo",
            "selected:redo",
            "focused:redo",
        ] {
            assert!(ask(check).starts_with("could not tell"), "{check}");
        }
        assert!(ask("no-text:failed").contains("status text shows"));
        assert!(ask("enabled:undo").contains("undo is disabled"));
    }

    #[test]
    fn a_picture_that_is_not_whole_proves_nothing() {
        let judge = |check: &str, trust: Trust| {
            let frame = Frame::from_bgra(1, 1, [96.0; 2], vec![0; 4]).unwrap();
            let scene = Scene {
                shot: Some(Shot { frame, trust }),
                ..Default::default()
            };
            let verdict = judge(&check.parse().unwrap(), &scene, Path::new(""));
            verdict.map_or_else(|miss| miss.why, |()| "ok".into())
        };
        assert_eq!(judge("no-hints", Trust::Good), "ok");
        for trust in [
            Trust::Blank,
            Trust::Stale,
            Trust::Partial("its content is missing".into()),
        ] {
            let hints = judge("no-hints", trust.clone());
            assert!(hints.starts_with("could not tell. "), "{hints}");
            let same = judge("same:main", trust);
            assert!(!same.contains("is kept"), "{same}");
        }
        let same = judge("same:main", Trust::Partial("its content is missing".into()));
        assert!(
            same.ends_with("not whole: its content is missing"),
            "{same}"
        );
    }

    #[test]
    fn an_app_that_ended_passes_only_with_its_exit_code() {
        let check = |check: &str| judge_ended(&[check.parse().unwrap()], 3).remove(0);
        assert!(check("exited:3").is_ok());
        for wrong in ["exited:0", "running", "no-text:x", "text:x"] {
            assert!(
                check(wrong).unwrap_err().why.contains("exit code"),
                "{wrong}"
            );
        }
    }

    #[test]
    fn tasks_are_steps_checks_or_waits() {
        for task in [
            "click:a:b",
            "mouse-down:a",
            "text:Saved: 3",
            "value:a==",
            "wait-for:no-text:Loading",
            "exited:3221225477",
            "running",
            "no-hints",
            "same:Main 1",
        ] {
            assert_eq!(task.parse::<Task>().unwrap().to_string(), task);
        }
        assert_eq!(
            "exited:-1".parse::<Check>().unwrap(),
            Check::Exited(u32::MAX)
        );
        for wrong in [
            "clik:a",
            "press:a",
            "text:",
            "value:a",
            "exited:x",
            "same:../a",
            "wait-for:click:a",
            "running:x",
        ] {
            assert!(wrong.parse::<Task>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn checks_in_a_row_are_asked_together() {
        let tasks: Vec<Task> = ["text:a", "running", "wait-for:text:b", "text:c", "click:d"]
            .map(|task| task.parse().unwrap())
            .into();
        assert_eq!(leading(&tasks).len(), 2);
        assert_eq!(leading(&tasks[2..]).len(), 1);
        assert!(leading(&tasks[2..])[0].1);
        assert_eq!(leading(&tasks[3..]).len(), 1);
        assert!(leading(&tasks[4..]).is_empty());
    }
}
