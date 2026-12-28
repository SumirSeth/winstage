//! Answers as plain lines. An agent pays for every word it reads, so these are
//! about a third of the same answer in JSON. A line that is not a control or a
//! path begins with what it is.

use std::fmt::Write;

use serde_json::{Map, Value};

/// More lines than this are cut, unless all are asked for.
const MOST_CONTROLS: usize = 80;
/// And of those that have moved, which are many when a window gets another size.
const MOST_MOVED: usize = 12;
/// Longer names and values are cut, except in a look at one control.
const MOST_LETTERS: usize = 100;

/// The answer of `open`, with the name of the session that is open now.
pub fn of_open(answer: &Map<String, Value>) -> String {
    let session = answer.get("session").and_then(Value::as_str);
    // If the app has ended already, there is nothing to name.
    let session = session.filter(|_| !answer.contains_key("why"));
    let mut lines = Lines(String::new());
    if let Some(session) = session {
        lines.add(&format!("session {session}"));
    }
    lines.0 + &of(answer)
}

pub fn of(answer: &Map<String, Value>) -> String {
    let mut lines = Lines(String::new());
    let get = |name: &str| answer.get(name).unwrap_or(&Value::Null);
    if let Some(harm) = get("user_desktop").as_str() {
        lines.add(&format!("YOUR DESKTOP: {harm}"));
        lines.add("Stop here and tell the person at this PC before winstage is used again.");
    }
    if get("replaced") == true {
        lines.add("replaced the session that ran this file before");
    }
    for problem in list(get("problems")) {
        lines.add(&format!("problem: {}", word(problem)));
    }
    let checks = list(get("checks"));
    let passed: Vec<_> = checks
        .iter()
        .filter(|check| check["ok"] == true)
        .map(|check| word(&check["check"]))
        .collect();
    if !passed.is_empty() {
        lines.add(&format!("true: {}", passed.join(", ")));
    }
    // An app that ends well is worth a line, too.
    if get("why") == "exited" && get("ok") == true {
        lines.add(&format!("the app closed, exit code {}", get("exit_code")));
    }
    let not_done: Vec<_> = list(get("not_run")).iter().map(argument).collect();
    if !not_done.is_empty() {
        lines.add(&format!("not done: {}", not_done.join(" ")));
    }
    let output = list(get("app_output_end"));
    if !output.is_empty() {
        lines.add(&format!("last output, from {}", word(get("app_output"))));
        for line in output {
            lines.add(&format!("  {}", word(line)));
        }
    }
    if get("nothing_changed") == true {
        lines.add("nothing changed");
    }
    if get("controls_unchanged") == true {
        lines.add("nothing changed in the list of controls");
    }
    for session in list(get("sessions")) {
        let minutes = session["idle"].as_u64().unwrap_or(0) / 60;
        lines.add(&format!(
            "{} {} (idle {minutes} min)",
            word(&session["session"]),
            word(&session["app"]),
        ));
    }
    if answer.contains_key("sessions") && list(get("sessions")).is_empty() {
        lines.add("no session is open");
    }
    // One that ended badly is among the problems.
    for end in list(get("ended"))
        .iter()
        .filter(|end| end["exit_code"] == 0)
    {
        let name = word(&end["session"]);
        lines.add(&format!(
            "the app of {name} had closed by itself, exit code 0"
        ));
    }
    if answer.contains_key("closed") {
        let names: Vec<_> = list(get("closed")).iter().map(word).collect();
        lines.add(&match names.len() {
            0 => "no session is open".into(),
            _ => format!("closed {}", names.join(", ")),
        });
    }
    run(&mut lines, answer);
    windows_and_controls(&mut lines, answer);
    if let Some(control) = answer.get("control") {
        lines.add(&control_line(control, usize::MAX));
        let place = place(&control["bounds"]);
        lines.add(&format!("at {place}"));
    }
    for (sign, name) in [("+", "added"), ("~", "changed"), ("-", "removed")] {
        for control in list(get(name)) {
            lines.add(&format!("{sign} {}", control_line(control, MOST_LETTERS)));
        }
        if let Some(more) = get(&format!("more_{name}")).as_u64() {
            lines.add(&format!("{sign} {more} more"));
        }
    }
    let moved = list(get("moved"));
    if !moved.is_empty() {
        let some: Vec<_> = moved.iter().take(MOST_MOVED).map(word).collect();
        let mut line = format!("moved or resized: {}", some.join(", "));
        let unsaid = get("more_moved").as_u64().unwrap_or(0) as usize;
        let more = moved.len() - some.len() + unsaid;
        if more > 0 {
            write!(line, " and {more} more").unwrap();
        }
        lines.add(&line);
    }
    if answer.contains_key("looks") {
        let looks: Vec<_> = list(get("looks")).iter().map(word).collect();
        lines.add(&format!("looks: {}", looks.join(", ")));
    }
    for hint in list(get("hints")) {
        lines.add(&format!("hint: {}", word(hint)));
    }
    if let Some(more) = get("more_hints").as_u64() {
        lines.add(&format!(
            "{more} more hints. See all: winstage expect no-hints"
        ));
    }
    if let Some(path) = get("kept").as_str() {
        lines.add(&format!("kept {path}"));
    }
    for note in list(get("notes")) {
        lines.add(&format!("note: {}", word(note)));
    }
    for picture in list(get("pictures")) {
        let path = word(&picture["picture"]);
        lines.add(&match (&picture["name"], picture["after_step"].as_u64()) {
            (Value::String(name), Some(0)) => format!("picture {name}, before the steps: {path}"),
            (Value::String(name), Some(step)) => {
                format!("picture {name}, after step {step}: {path}")
            }
            _ => format!("picture {path}"),
        });
        lines.windows_shown([&picture["shows"], &picture["lacks"]]);
    }
    if let Some(picture) = get("picture").as_str() {
        // Those of the steps show another moment.
        let end = match list(get("pictures")).is_empty() {
            true => "picture",
            false => "picture at the end:",
        };
        let mut line = format!("{end} {picture}");
        if get("same_picture") == true {
            line.push_str(" (as before)");
        } else if let Some(area) = answer.get("changed_area") {
            write!(line, " (changed: {})", place(area)).unwrap();
        }
        lines.add(&line);
    } else if let Some(area) = answer.get("changed_area") {
        lines.add(&format!("drawn differently: {}", place(area)));
    }
    lines.windows_shown([get("picture_shows"), get("not_in_picture")]);
    for check in checks {
        if let Some(picture) = check["picture"].as_str() {
            lines.add(&format!("difference {picture}"));
        }
    }
    lines.0
}

/// What only run and the commands for recordings have.
fn run(lines: &mut Lines, answer: &Map<String, Value>) {
    let get = |name: &str| answer.get(name).unwrap_or(&Value::Null);
    if answer.contains_key("out") && get("ok") == true {
        lines.add("passed");
    }
    for (index, step) in list(get("steps")).iter().enumerate() {
        let mut line = format!("{} {}", index + 1, word(&step["step"]));
        if step["ok"] != true {
            line.push_str(" failed");
        }
        let mut say = |text: String| write!(line, "; {text}").unwrap();
        for (sign, name) in [("+", "added"), ("~", "changed")] {
            for control in list(&step[name]).iter().take(5) {
                say(format!("{sign} {}", control_line(control, 40)));
            }
        }
        if let Some(count) = list(&step["removed"]).len().checked_sub(1) {
            say(format!("{} gone", count + 1));
        }
        for window in list(&step["lacks"]) {
            say(format!("not in the picture: {}", lack(window)));
        }
        for name in ["note", "picture"] {
            if let Some(text) = step[name].as_str() {
                say(text.into());
            }
        }
        lines.add(&line);
    }
    if let Some(checked) = answer.get("checked") {
        lines.add(&format!(
            "flickers: {} in {} frames, {} judged",
            list(get("flickers")).len(),
            get("frames"),
            checked["judged"]
        ));
    }
    for flicker in list(get("flickers")).iter().take(10) {
        let mut line = format!(
            "  frame {} for {}, {} pixels at {}",
            flicker["index"],
            flicker["frames"],
            flicker["pixels"],
            place(&flicker["bounds"])
        );
        if let Some(picture) = flicker["picture"].as_str() {
            write!(line, ", {picture}").unwrap();
        }
        lines.add(&line);
    }
    for name in ["recording", "report"] {
        if let Some(path) = get(name).as_str() {
            lines.add(&format!("{name} {path}"));
        }
    }
}

/// Controls of the main window first, and then those of each other window.
fn windows_and_controls(lines: &mut Lines, answer: &Map<String, Value>) {
    if answer.contains_key("out") {
        // The list at the end of a run is in result.json.
        return;
    }
    let windows = list(answer.get("windows").unwrap_or(&Value::Null));
    let controls = list(answer.get("controls").unwrap_or(&Value::Null));
    let most = match answer.get("all") {
        Some(_) => usize::MAX,
        None => MOST_CONTROLS,
    };
    let window_of = |control: &Value| control["state"]["window"].as_i64();
    let is_open = |handle| {
        windows
            .iter()
            .any(|window| window["handle"].as_i64() == handle)
    };
    let mut left = most;
    let mut explained = false;
    let mut add = |lines: &mut Lines, chosen: &dyn Fn(&Value) -> bool| {
        for control in controls.iter().filter(|control| chosen(control)) {
            if left > 0 {
                left -= 1;
                let mut line = line_for(control, MOST_LETTERS, true);
                if !explained && let Some(id) = control["state"]["automation_id"].as_str() {
                    explained = true;
                    line.push_str(&format!(" (#{id}: its automation ID)"));
                }
                lines.add(&line);
            }
        }
    };
    for (index, window) in windows.iter().enumerate() {
        let bounds = &window["bounds"];
        let mut line = format!(
            "window {:?} {}x{}",
            word(&window["title"]),
            bounds["width"],
            bounds["height"]
        );
        match window["blocked_by"].as_str() {
            Some(by) => write!(line, ", blocked while {by:?} is open").unwrap(),
            None if window["enabled"] == false => line.push_str(", disabled by the app"),
            None => {}
        }
        lines.add(&line);
        let handle = window["handle"].as_i64();
        add(lines, &|control| match window_of(control) {
            None => index == 0,
            other if is_open(other) => other == handle,
            _ => index == 0,
        });
    }
    if windows.is_empty() {
        add(lines, &|_| true);
    }
    // The answer may hold only the first of them.
    let unsaid = answer.get("more_controls").and_then(Value::as_u64);
    let more = controls.len().saturating_sub(most) + unsaid.unwrap_or(0) as usize;
    if more > 0 {
        lines.add(&format!(
            "{more} more. Find one: winstage look TEXT. List them: winstage look --all"
        ));
    }
    if controls.is_empty() && answer.contains_key("controls") {
        lines.add("no controls");
    }
}

struct Lines(String);

impl Lines {
    /// One line, whatever is in it: an app must not fake others.
    fn add(&mut self, line: &str) {
        for letter in line.chars() {
            match letter {
                '\n' => self.0.push_str("\\n"),
                letter if letter.is_control() => self.0.push(' '),
                letter => self.0.push(letter),
            }
        }
        self.0.push('\n');
    }

    /// Which windows the picture above shows, and which not.
    fn windows_shown(&mut self, [shows, lacks]: [&Value; 2]) {
        let names: Vec<_> = list(shows).iter().map(Value::to_string).collect();
        if !names.is_empty() {
            self.add(&format!("  shows: {}", names.join(", ")));
        }
        for window in list(lacks) {
            self.add(&format!("  not in it: {}", lack(window)));
        }
    }
}

fn lack(window: &Value) -> String {
    format!("{}: {}", window["window"], word(&window["why"]))
}

/// A step as it can be given again, in PowerShell as well as in Bash.
fn argument(step: &Value) -> String {
    let step = word(step);
    let plain = |letter: char| letter.is_alphanumeric() || "-_:=.,+/\\@%".contains(letter);
    if step.chars().all(plain) && !step.contains('\\') {
        step
    } else if !step.contains(['"', '$', '`', '\\', '!']) {
        format!("\"{step}\"")
    } else if !step.contains('\'') {
        format!("'{step}'")
    } else {
        format!("'{}'", step.replace('\'', "''"))
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn word(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), Into::into)
}

fn place(bounds: &Value) -> String {
    format!(
        "{},{} {}x{}",
        bounds["x"], bounds["y"], bounds["width"], bounds["height"]
    )
}

/// `save button "Save" enabled:false`.
///
/// In a list, a state of the app's own that is false is left out: an app may
/// name every state it knows for each control.
fn control_line(control: &Value, most: usize) -> String {
    line_for(control, most, false)
}

fn line_for(control: &Value, most: usize, in_list: bool) -> String {
    let mut line = format!("{} {}", word(&control["id"]), word(&control["role"]));
    let name = word(&control["name"]);
    if !name.is_empty() && !control["name"].is_null() {
        write!(line, " {}", quoted(&name, most)).unwrap();
    }
    let mut state = control["state"].clone();
    if in_list && let Some(fields) = state.as_object_mut() {
        const TELL: [&str; 3] = ["enabled", "checked", "expanded"];
        fields.retain(|name, value| *value != false || TELL.contains(&name.as_str()));
    }
    add_state(&mut line, &state, most);
    if control["was"].is_object() {
        line.push_str(", was");
        add_state(&mut line, &control["was"], most);
    }
    line
}

fn add_state(line: &mut String, state: &Value, most: usize) {
    match state {
        Value::Null => {}
        Value::Object(fields) => {
            for (name, value) in fields {
                match (name.as_str(), value) {
                    // Its window is a heading, or the main one.
                    ("window", _) => {}
                    ("automation_id", id) => write!(line, " #{}", word(id)).unwrap(),
                    (_, Value::String(text)) => {
                        write!(line, " {name}:{}", quoted(text, most)).unwrap();
                    }
                    _ => write!(line, " {name}:{value}").unwrap(),
                }
            }
        }
        Value::String(text) => write!(line, " {}", quoted(text, most)).unwrap(),
        value => write!(line, " {value}").unwrap(),
    }
}

fn quoted(text: &str, most: usize) -> String {
    let count = text.chars().count();
    if count <= most {
        return format!("\"{text}\"");
    }
    let start: String = text.chars().take(most).collect();
    format!("\"{start}\"... ({count} letters)")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn text(answer: Value) -> String {
        of(answer.as_object().unwrap())
    }

    #[test]
    fn controls_stand_below_their_window() {
        let window = |handle: i64, title: &str| json!({ "handle": handle, "title": title, "bounds": { "x": 0, "y": 0, "width": 30, "height": 20 } });
        let answer = json!({
            "ok": true, "session": "a",
            "windows": [window(1, "Main"), window(2, "Really?")],
            "controls": [
                { "id": "yes", "role": "button", "name": "Yes", "state": { "window": 2 } },
                { "id": "1", "role": "checkbox", "name": "Dark", "state": { "checked": false, "hovered": false, "automation_id": "dark" } },
                { "id": "2", "role": "edit", "name": "", "state": { "value": "two\nlines" } },
            ],
            "picture": r"C:\1.png",
        });
        assert_eq!(
            text(answer),
            concat!(
                "window \"Main\" 30x20\n",
                "1 checkbox \"Dark\" #dark checked:false (#dark: its automation ID)\n",
                "2 edit value:\"two\\nlines\"\n",
                "window \"Really?\" 30x20\n",
                "yes button \"Yes\"\n",
                "picture C:\\1.png\n",
            )
        );
    }

    #[test]
    fn changes_are_a_line_each() {
        let answer = json!({
            "ok": true,
            "added": [{ "id": "4", "role": "text", "name": "Saved" }],
            "changed": [{ "id": "1", "role": "button", "name": "Save", "state": { "enabled": false }, "was": { "focused": true } }],
            "removed": [{ "id": "3", "role": "listitem", "name": "Milk" }], "moved": ["1", "5"],
            "picture": r"C:\2.png",
            "changed_area": { "x": 1, "y": 2, "width": 3, "height": 4 },
        });
        assert_eq!(
            text(answer),
            "+ 4 text \"Saved\"\n~ 1 button \"Save\" enabled:false, was focused:true\n- 3 listitem \"Milk\"\nmoved or resized: 1, 5\npicture C:\\2.png (changed: 1,2 3x4)\n"
        );
        assert_eq!(
            text(json!({ "ok": true, "nothing_changed": true })),
            "nothing changed\n"
        );
        assert_eq!(
            text(json!({ "ok": true, "controls_unchanged": true, "notes": ["blank"] })),
            "nothing changed in the list of controls\nnote: blank\n"
        );
    }

    #[test]
    fn a_picture_names_its_windows_and_a_blocked_one_is_marked() {
        let bounds = json!({ "x": 0, "y": 0, "width": 30, "height": 20 });
        let windows = json!([
            { "handle": 1, "title": "Notes", "bounds": bounds, "enabled": false, "blocked_by": "Really?" },
            { "handle": 2, "title": "Really?", "bounds": bounds, "owner": 1 },
            { "handle": 3, "title": "Log", "bounds": bounds, "enabled": false },
        ]);
        assert_eq!(
            text(json!({
                "ok": true, "windows": windows, "picture": "2.png",
                "picture_shows": ["Notes", "Really?"],
                "not_in_picture": [{ "window": "Log", "why": "it is blank" }],
            })),
            concat!(
                "window \"Notes\" 30x20, blocked while \"Really?\" is open\n",
                "window \"Really?\" 30x20\n",
                "window \"Log\" 30x20, disabled by the app\n",
                "picture 2.png\n",
                "  shows: \"Notes\", \"Really?\"\n",
                "  not in it: \"Log\": it is blank\n",
            )
        );
        let step = json!({ "name": "a", "after_step": 1, "picture": "a.png", "shows": ["Notes"] });
        assert_eq!(
            text(json!({ "ok": true, "pictures": [step] })),
            "picture a, after step 1: a.png\n  shows: \"Notes\"\n"
        );
    }

    #[test]
    fn what_was_not_done_can_be_given_again() {
        let steps = json!([
            "set:name=Ada Lovelace",
            "click:save",
            "text:a \"b\"",
            "type:it's $5",
            "type:a\\b"
        ]);
        assert_eq!(
            text(json!({ "ok": false, "not_run": steps })),
            "not done: \"set:name=Ada Lovelace\" click:save 'text:a \"b\"' 'type:it''s $5' 'type:a\\b'\n"
        );
    }

    #[test]
    fn open_names_its_session() {
        let open = |answer: Value| of_open(answer.as_object().unwrap());
        let answer = json!({ "ok": true, "session": "app", "picture": "1.png" });
        assert_eq!(open(answer), "session app\npicture 1.png\n");
        let ended = json!({ "ok": true, "session": "app", "why": "exited", "exit_code": 0 });
        assert_eq!(open(ended), "the app closed, exit code 0\n");
    }

    #[test]
    fn many_that_moved_are_counted() {
        let ids: Vec<_> = (0..20).map(|id| id.to_string()).collect();
        let said = text(json!({ "ok": true, "moved": ids, "more_moved": 3 }));
        assert_eq!(
            said,
            "moved or resized: 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11 and 11 more\n"
        );
    }

    #[test]
    fn pictures_say_which_moment_they_show() {
        let pictures = json!([
            { "name": "old", "after_step": 0, "picture": "o.png" },
            { "name": "mid", "after_step": 4, "picture": "m.png" },
        ]);
        assert_eq!(
            text(json!({ "ok": true, "pictures": pictures, "picture": "9.png" })),
            "picture old, before the steps: o.png\npicture mid, after step 4: m.png\npicture at the end: 9.png\n"
        );
        assert_eq!(
            text(json!({ "ok": true, "pictures": [{ "picture": "1.png" }] })),
            "picture 1.png\n"
        );
    }

    #[test]
    fn close_tells_how_an_app_ended_by_itself() {
        let ended = json!([{ "session": "a", "exit_code": 0 }, { "session": "b", "exit_code": 3 }]);
        assert_eq!(
            text(json!({ "ok": false, "problems": ["b ended"], "ended": ended, "closed": ["c"] })),
            "problem: b ended\nthe app of a had closed by itself, exit code 0\nclosed c\n"
        );
    }

    #[test]
    fn harm_to_the_desktop_stands_first_and_is_no_problem_of_the_app() {
        let said =
            text(json!({ "ok": false, "user_desktop": "A window came on top", "closed": ["a"] }));
        assert!(
            said.starts_with("YOUR DESKTOP: A window came on top\nStop here"),
            "{said}"
        );
        assert!(
            said.ends_with("closed a\n") && !said.contains("problem:"),
            "{said}"
        );
    }

    #[test]
    fn checks_hints_and_kept_pictures_are_a_line_each() {
        let said = text(json!({
            "ok": false,
            "problems": ["same:a failed: 1 place differs"],
            "checks": [
                { "check": "text:Saved", "ok": true },
                { "check": "running", "ok": true },
                { "check": "same:a", "ok": false, "problem": "1 place differs", "picture": "d.png" },
            ],
            "hints": ["save has no size: 0x0"], "more_hints": 2, "kept": "k.png",
        }));
        assert_eq!(
            said,
            "problem: same:a failed: 1 place differs\ntrue: text:Saved, running\nhint: save has no size: 0x0\n2 more hints. See all: winstage expect no-hints\nkept k.png\ndifference d.png\n"
        );
    }

    #[test]
    fn long_lists_and_names_are_cut() {
        let controls: Vec<_> = (0..100)
            .map(|id| json!({ "id": id, "role": "text", "name": "x".repeat(200) }))
            .collect();
        let short = text(json!({ "controls": controls }));
        assert_eq!(short.lines().count(), 81);
        assert!(short.contains("(200 letters)") && short.contains("20 more"));
        let all = text(json!({ "controls": controls, "all": true }));
        assert_eq!(all.lines().count(), 100);
        // The answer itself may leave out some.
        let most = text(
            json!({ "controls": controls, "more_controls": 700, "added": controls, "more_added": 9 }),
        );
        assert!(most.contains("720 more. Find one") && most.contains("+ 9 more"));
    }
}
