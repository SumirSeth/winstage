//! The run command: open an app, do steps, end it, and report.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::{Map, Value, json};
use winstage::{FrameInfo, RecordingReader, Report, Result, Step};

use crate::{
    checks::Task,
    report::{self, Page, Picture},
    session::{
        changes::{self, add_list, for_answer},
        client::Harmed,
        host::{OUTPUT, last_lines},
        run::{Ended, Record, Run},
    },
};

use super::{
    Answer, COULD_NOT_RUN, FINE, FOUND, HARMED,
    args::RunOptions,
    document, error, exit_code, fresh_folder, is_crash,
    recording::{self, Hit, rounded},
    text,
};

const MOST_BLIP_PICTURES: usize = 20;

pub fn run(options: &RunOptions) -> Result<Answer> {
    let (out, made) = output_folder(options.out.as_deref())?;
    let session = Session::start(out.clone(), options).inspect_err(|cause| {
        if cause.is::<Harmed>() {
            // Leave what the app has said.
            return;
        }
        let _ = fs::remove_file(out.join(OUTPUT));
        if made {
            // Fails if someone else has put a file there, as it should.
            let _ = fs::remove_dir(&out);
        }
    })?;
    session.finish(options)
}

fn temp_folder() -> PathBuf {
    std::env::temp_dir().join("winstage")
}

/// The folder, which is empty, and whether this run made it.
fn output_folder(chosen: Option<&Path>) -> Result<(PathBuf, bool)> {
    let Some(chosen) = chosen else {
        let target = std::path::absolute("target")?;
        let parent = if target.is_dir() {
            target.join("winstage")
        } else {
            temp_folder()
        };
        return Ok((fresh_folder(&parent)?, true));
    };
    let folder = std::path::absolute(chosen)?;
    if folder.exists() && !folder.is_dir() {
        return Err(error(format!(
            "--out {} is a file. Choose a new folder",
            folder.display()
        )));
    }
    let made = !folder.exists();
    fs::create_dir_all(&folder)
        .map_err(|cause| error(format!("cannot create {}: {cause}", folder.display())))?;
    if fs::read_dir(&folder)?.next().is_some() {
        return Err(error(format!(
            "--out {} has files in it, and winstage does not overwrite them. Choose a new folder, or leave out --out to get a fresh one each time",
            folder.display()
        )));
    }
    Ok((folder, made))
}

fn found(flickers: usize) -> String {
    let count = match flickers {
        1 => "1 flicker".into(),
        count => format!("{count} flickers"),
    };
    format!(
        "Found {count}: something appeared or vanished for a moment. See the pictures of before, during and after."
    )
}

/// One finished run of the app.
struct Session {
    app: PathBuf,
    out: PathBuf,
    outcome: Ended,
    time: Duration,
    record: Record,
}

struct Verdict {
    code: u8,
    problems: Vec<String>,
}

impl Verdict {
    fn add(&mut self, code: u8, problem: impl Into<String>) {
        self.code = self.code.max(code);
        self.problems.push(problem.into());
    }
}

impl Session {
    fn start(out: PathBuf, options: &RunOptions) -> Result<Self> {
        let (outcome, time, record) = Run {
            app: &options.app,
            args: &options.args,
            env: &options.env,
            steps: &options.steps,
            record: options.record,
            timeout: options.timeout,
            out: &out,
        }
        .ask()?;
        Ok(Self {
            app: options.app.clone(),
            out,
            outcome,
            time,
            record,
        })
    }

    fn verdict(&self, wanted: &[Task]) -> Verdict {
        judge(&self.record, self.outcome, self.time, wanted)
    }

    fn controls(&self) -> &[Value] {
        let mut steps = self.record.steps.iter().rev();
        let last = steps.find_map(|step| step["controls"].as_array());
        last.unwrap_or(&self.record.before)
    }

    fn finish(&self, options: &RunOptions) -> Result<Answer> {
        let mut verdict = self.verdict(&options.steps);
        let path = self.out.join("recording.wsr");
        // A more basic problem already explains why there is little to check.
        let usable = options.record
            && self.record.trouble.is_none()
            && self.outcome != Ended::Cancelled
            && self.outcome != Ended::NoWindow;
        let mut recording = None;
        if usable {
            match recording::open(&path) {
                Ok(opened) => recording = Some(opened),
                Err(cause) => verdict.add(COULD_NOT_RUN, format!("{cause}.")),
            }
        }
        let mut checked = None;
        let mut hits = Vec::new();
        let mut blip_pictures = Vec::new();
        if let (Some(check), Some(recording)) = (&options.flicker, &mut recording) {
            match recording::look_for_blips(recording, check) {
                Ok(report) => {
                    if !report.blips.is_empty() {
                        verdict.add(FOUND, found(report.blips.len()));
                    }
                    if let Some(problem) = recording::incomplete(recording) {
                        verdict.add(FOUND, format!("{problem}."));
                    }
                    let tolerance = check.tolerance;
                    let saved = self.save_blips(
                        recording,
                        &report,
                        tolerance,
                        &mut hits,
                        &mut blip_pictures,
                    );
                    if let Err(cause) = saved {
                        verdict.add(
                            FOUND,
                            format!("Cannot save the pictures of flickers: {cause}."),
                        );
                    }
                    checked = Some(report);
                }
                Err(cause) => verdict.add(COULD_NOT_RUN, format!("{cause}.")),
            }
        }
        let notes = notes(&self.record, &options.steps, recording.as_mut());
        let report_path = self.out.join("report.html");
        let page = self.page(options, &verdict, &notes, recording.as_ref(), &hits);
        let page = Page {
            blip_count: checked.as_ref().map(|report| report.blips.len()),
            ..page
        };
        let reported = report::html(&page).and_then(|html| Ok(fs::write(&report_path, html)?));
        drop(page);
        if let Err(cause) = &reported {
            verdict.add(FOUND, format!("Cannot write report.html: {cause}."));
        }
        let failed = !verdict.problems.is_empty();
        let mut fields = Map::new();
        let mut add = |name: &str, value: Value| fields.insert(name.into(), value);
        add("ok", json!(!failed));
        if let Some(harm) = &self.record.harm {
            add("user_desktop", json!(harm));
        } else if failed {
            add("problems", json!(verdict.problems));
        }
        add("app", json!(text(&self.app)));
        if let Ended::Exited(code) = self.outcome {
            add("exit_code", json!(code));
        }
        add("out", json!(text(&self.out)));
        if reported.is_ok() {
            add("report", json!(text(&report_path)));
        }
        let output = self.out.join(OUTPUT);
        let lines = last_lines(&output).unwrap_or_default();
        if !lines.is_empty() {
            add("app_output", json!(text(&output)));
            if failed {
                add("app_output_end", json!(lines));
            }
        }
        if let Some(recording) = &recording {
            add("recording", json!(text(&path)));
            for (name, value) in recording::counts(recording, checked.as_ref()) {
                add(name, value);
            }
        }
        if !options.steps.is_empty() {
            add("steps", self.short_steps(&notes));
            let missing = options.steps.iter().skip(self.record.steps.len());
            let missing: Vec<_> = missing.map(ToString::to_string).collect();
            if !missing.is_empty() {
                add("not_run", json!(missing));
            }
        }
        if let Some(report) = &checked {
            add("flicker_count", json!(report.blips.len()));
            add("flickers", recording::list(&report.blips, &blip_pictures));
        }
        let controls = self.controls().iter().cloned().map(for_answer);
        add_list(&mut fields, "controls", controls.collect());
        // The answer goes to stdout even if it cannot be saved as well.
        if let Err(cause) = fs::write(self.out.join("result.json"), document(&fields)) {
            eprintln!("winstage: cannot write result.json: {cause}");
        }
        Ok(Answer {
            code: verdict.code,
            fields,
        })
    }

    /// Pictures of the first blips. Keeps what it got done before an error.
    fn save_blips(
        &self,
        recording: &mut RecordingReader,
        report: &Report,
        tolerance: u8,
        hits: &mut Vec<Hit>,
        pictures: &mut Vec<PathBuf>,
    ) -> Result<()> {
        if report.blips.is_empty() {
            return Ok(());
        }
        let folder = self.out.join("flickers");
        for (index, blip) in report.blips.iter().take(MOST_BLIP_PICTURES).enumerate() {
            hits.push(Hit::load(recording, blip, tolerance)?);
            let hit = &hits[index];
            fs::create_dir_all(&folder)?;
            let path = folder.join(format!("{}-frame-{}.png", index + 1, hit.index));
            fs::write(&path, hit.picture()?.png()?)?;
            pictures.push(path);
        }
        Ok(())
    }

    fn page<'a>(
        &'a self,
        options: &'a RunOptions,
        verdict: &'a Verdict,
        notes: &'a [Option<&'a str>],
        recording: Option<&RecordingReader>,
        hits: &'a [Hit],
    ) -> Page<'a> {
        let pictures = self.record.steps.iter().filter_map(|step| {
            let path = PathBuf::from(step["picture"].as_str()?);
            Some(Picture {
                name: path.file_stem().map(text).unwrap_or_default(),
                png: fs::read(&path).ok()?,
                controls: step["controls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(changes::MOST)
                    .cloned()
                    .map(for_answer)
                    .collect(),
            })
        });
        Page {
            app: self.app.file_name().map(text).unwrap_or_default(),
            command: command_line(&self.app, &options.args),
            problems: &verdict.problems,
            outcome: self.outcome,
            time: self.time,
            wanted: &options.steps,
            before: &self.record.before,
            steps: &self.record.steps,
            notes,
            frames: recording.map(|recording| recording.info().len()),
            dropped: recording.map_or(0, RecordingReader::dropped),
            blip_count: None,
            hits,
            pictures: pictures.collect(),
            output: last_lines(&self.out.join(OUTPUT)).unwrap_or_default(),
        }
    }

    /// The steps without their full control lists.
    fn short_steps(&self, notes: &[Option<&str>]) -> Value {
        let mut before = self.record.before.clone();
        let steps = self.record.steps.iter().zip(notes);
        steps
            .map(|(step, note)| {
                let mut short = Map::new();
                for name in ["step", "ok", "error", "picture"] {
                    if !step[name].is_null() {
                        short.insert(name.into(), step[name].clone());
                    }
                }
                if let Some(time) = step["ms"].as_f64() {
                    short.insert("ms".into(), json!(rounded(time)));
                }
                // Missing when the step closed the app.
                if let Some(controls) = step["controls"].as_array() {
                    let cut = step["controls_cut"] == true;
                    let (changes, next) = changes::of_lists(&before, controls, cut);
                    changes.add_to(&mut short);
                    before = next;
                }
                if let Some(note) = note.or(step["note"].as_str()) {
                    short.insert("note".into(), json!(note));
                }
                Value::Object(short)
            })
            .collect()
    }
}

/// Whether a frame in this time differs from the one before it in the same
/// window, or `None` if that cannot be told. Times are milliseconds.
fn drew_something_new(recording: &mut RecordingReader, from: f64, to: f64) -> Option<bool> {
    let time = |info: &FrameInfo| info.time.as_secs_f64() * 1000.0;
    let info = recording.info();
    let first = info.partition_point(|info| time(info) < from);
    let end = info.partition_point(|info| time(info) < to);
    if first == 0 || recording.dropped() > 0 {
        return None;
    }
    for index in first..end {
        let info = &recording.info()[..=index];
        let place = |info: &FrameInfo| (info.placement, info.size);
        let before = info[..index]
            .iter()
            .rposition(|before| before.placement.window == info[index].placement.window);
        let Some(before) = before.filter(|&at| place(&info[at]) == place(&info[index])) else {
            return Some(true);
        };
        let before = recording.frame(before).ok()?;
        if recording.frame(index).ok()?.bgra() != before.bgra() {
            return Some(true);
        }
    }
    Some(false)
}

/// For each step, a note if it was to do something and nothing came of it. An
/// effect may take a while, so the waits and pictures after it count as well.
fn notes(
    record: &Record,
    wanted: &[Task],
    mut recording: Option<&mut RecordingReader>,
) -> Vec<Option<&'static str>> {
    let steps = record.steps.as_slice();
    let first = json!(record.before);
    let mut before = &first;
    let mut cut = record.before_cut;
    steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            if step["closed"] == true {
                return Some("The app closed.");
            }
            let old = std::mem::replace(&mut before, &step["controls"]);
            let was_cut = std::mem::replace(&mut cut, step["controls_cut"] == true);
            if (cut || was_cut) && !step["note"].is_null() {
                return None;
            }
            if cut {
                return Some("The list of controls is incomplete, so what is gone is not told.");
            }
            if was_cut {
                return Some(
                    "The list of controls was incomplete before, so what is new may have been there already.",
                );
            }
            let is_action = |index: &usize| matches!(wanted.get(*index), Some(Task::Step(Step::Action(_))));
            if !is_action(&index) || step["ok"] != true {
                return None;
            }
            let next = (index + 1..steps.len()).find(is_action);
            let after = &steps[index..next.unwrap_or(steps.len())];
            if after.iter().any(|step| step["controls"] != *old || step["controls_cut"] == true) {
                return None;
            }
            let from = step["at"].as_f64()?;
            let to = next.map_or(f64::MAX, |next| steps[next]["at"].as_f64().unwrap_or(f64::MAX));
            let compare = |recording: &mut &mut RecordingReader| {
                drew_something_new(recording, from, to)
            };
            match recording.as_mut().map(compare) {
                Some(Some(true)) => None,
                Some(Some(false)) => {
                    Some("Nothing changed: the controls and the drawn pixels are as before.")
                }
                Some(None) => Some(
                    "The controls did not change. The pixels could not be compared, because frames are missing.",
                ),
                None => Some(
                    "The controls did not change. The pixels were not compared, which needs --record.",
                ),
            }
        })
        .collect()
}

fn judge(record: &Record, outcome: Ended, time: Duration, wanted: &[Task]) -> Verdict {
    let mut verdict = Verdict {
        code: FINE,
        problems: Vec::new(),
    };
    if let Some(harm) = &record.harm {
        // Nothing else matters next to this.
        verdict.add(HARMED, harm);
        return verdict;
    }
    if outcome == Ended::Cancelled {
        verdict.add(COULD_NOT_RUN, "Cancelled. The app has been ended.");
        return verdict;
    }
    let seconds = rounded(time.as_secs_f64());
    if outcome == Ended::NoWindow {
        verdict.add(
            COULD_NOT_RUN,
            format!(
                "The app showed no window for {seconds} s and was ended, so nothing was tested."
            ),
        );
        return verdict;
    }
    if let Some(trouble) = &record.trouble {
        let code = match outcome {
            Ended::Exited(0) | Ended::AfterSteps => COULD_NOT_RUN,
            _ => FOUND,
        };
        verdict.add(code, trouble);
        return verdict;
    }
    let steps = &record.steps;
    match &record.lost {
        None => {}
        Some((1, cause)) => verdict.add(FOUND, format!("1 frame could not be captured: {cause}")),
        Some((count, cause)) => verdict.add(
            FOUND,
            format!("{count} frames could not be captured. The first time: {cause}"),
        ),
    }
    for (index, step) in steps.iter().enumerate() {
        if step["ok"] != true {
            verdict.add(
                FOUND,
                format!(
                    "Step {}, {}, failed: {}",
                    index + 1,
                    step["step"].as_str().unwrap_or("unknown"),
                    step["error"].as_str().unwrap_or("no reason given")
                ),
            );
        }
    }
    let explained = !verdict.problems.is_empty();
    let missing = wanted.get(steps.len());
    match outcome {
        Ended::TimedOut => {
            let place = match missing {
                Some(step) => format!(" in step {} of {}, {step}", steps.len() + 1, wanted.len()),
                None => String::new(),
            };
            verdict.add(
                FOUND,
                format!(
                    "The app was ended after {seconds} s{place}. Raise --timeout if it needs longer."
                ),
            );
        }
        Ended::Exited(_) if record.exit_expected && missing.is_none() => {}
        Ended::Exited(code) if code != 0 && (is_crash(code) || !explained) => {
            let place = match missing {
                Some(step) if !explained => format!(" in step {}, {step}", steps.len() + 1),
                _ => String::new(),
            };
            verdict.add(
                FOUND,
                format!("The app ended with exit code {}{place}.", exit_code(code)),
            );
        }
        Ended::Exited(_) => {
            if let Some(step) = missing.filter(|_| !explained) {
                verdict.add(
                    FOUND,
                    format!(
                        "The app exited after {} of {} steps, before {step}.",
                        steps.len(),
                        wanted.len()
                    ),
                );
            }
        }
        _ => {}
    }
    verdict
}

/// For reading, not for a shell.
fn command_line(app: &Path, args: &[OsString]) -> String {
    let mut line = text(app);
    for arg in args {
        let arg = text(arg);
        if arg.is_empty() || arg.contains([' ', '"']) {
            line.push_str(&format!(" \"{arg}\""));
        } else {
            line.push_str(&format!(" {arg}"));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_with_an_incomplete_list_is_not_told_as_without_effect() {
        let step = |cut: bool| json!({ "step": "click:a", "ok": true, "at": 1.0, "controls": [], "controls_cut": cut });
        let record = Record {
            steps: vec![step(false), step(true), step(false)],
            ..Default::default()
        };
        let wanted = vec!["click:a".parse().unwrap(); 3];
        let notes = notes(&record, &wanted, None);
        let has = |index: usize, text: &str| notes[index].unwrap().contains(text);
        assert!(has(0, "did not change"));
        assert!(has(1, "is incomplete"));
        assert!(has(2, "was incomplete before"));
    }

    #[test]
    fn verdicts_name_the_cause_once() {
        let done = json!({ "step": "click:a", "ok": true });
        let failed = json!({ "step": "click:b", "ok": false, "error": "no such control" });
        let record = |steps: &[&Value]| Record {
            steps: steps.iter().map(|&step| step.clone()).collect(),
            ..Default::default()
        };
        let lost = |cause: &str| Record {
            lost: Some((2, cause.into())),
            ..record(&[&done, &done])
        };
        let trouble = Record {
            trouble: Some("It cannot.".into()),
            ..Default::default()
        };
        for (record, outcome, code, expected) in [
            (record(&[]), Ended::NoWindow, 2, "no window for 3 s"),
            (trouble, Ended::Exited(3), 1, "It cannot."),
            (
                record(&[&done, &failed]),
                Ended::Exited(1),
                1,
                "Step 2, click:b, failed: no such control",
            ),
            (record(&[&done]), Ended::Exited(0), 1, "after 1 of 2 steps"),
            (
                record(&[&done]),
                Ended::TimedOut,
                1,
                "in step 2 of 2, click:b",
            ),
            (
                record(&[&done, &done]),
                Ended::TimedOut,
                1,
                "after 3 s. Raise",
            ),
            (record(&[&done, &done]), Ended::Exited(7), 1, "exit code 7."),
            (
                record(&[&done]),
                Ended::Exited(0xc000_0005),
                1,
                "(access violation) in step 2, click:b",
            ),
            (
                lost("bad target"),
                Ended::AfterSteps,
                1,
                "2 frames could not be captured. The first time: bad target",
            ),
            (record(&[&done]), Ended::Cancelled, 2, "Cancelled"),
            (
                Record {
                    harm: Some("Something on your desktop changed".into()),
                    ..record(&[&done, &failed])
                },
                Ended::Cancelled,
                3,
                "your desktop",
            ),
            (
                Record {
                    exit_expected: true,
                    ..record(&[&done, &failed])
                },
                Ended::Exited(5),
                1,
                "no such control",
            ),
        ] {
            let wanted = ["click:a", "click:b"].map(|step| step.parse().unwrap());
            let verdict = judge(&record, outcome, Duration::from_secs(3), &wanted);
            let problems = verdict.problems.join("\n");
            assert_eq!(verdict.code, code, "{problems}");
            assert!(problems.contains(expected), "{problems}");
            assert_eq!(problems.lines().count(), 1, "{problems}");
        }
    }
}
