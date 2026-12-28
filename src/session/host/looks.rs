//! One state of the app at several window sizes, and in light and dark, side
//! by side in one picture.

use serde_json::{Map, Value, json};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GWL_STYLE, GetWindowLongW, WS_CAPTION, WS_THICKFRAME},
};
use winstage::{Action, Placement, Step};

use super::{HUNG, Host, accept, fail, main_alone, note};
use crate::{
    checks::{Task, compare, hints},
    cli::image::{Area, Image, sheets},
    session::Trouble,
    way::Window,
};

type Done<T> = std::result::Result<T, Trouble>;

/// What was seen at one size.
struct Look {
    label: String,
    image: Option<Image>,
    starts_row: bool,
    hints: Vec<hints::Hint>,
}

fn texts<'a>(answer: &'a Map<String, Value>, name: &str) -> impl Iterator<Item = &'a str> {
    let list = answer.get(name).and_then(Value::as_array);
    list.into_iter().flatten().filter_map(Value::as_str)
}

fn size(window: &Window) -> [u32; 2] {
    [window.bounds.width, window.bounds.height]
}

fn resize([width, height]: [u32; 2]) -> Step {
    Step::Action(Action::Resize { width, height })
}

fn theme(dark: bool) -> Step {
    Step::Action(Action::Theme { dark })
}

/// Its border cannot be dragged, so a person never sees another size.
fn is_fixed(window: &Window) -> bool {
    let style = unsafe { GetWindowLongW(HWND(window.handle as *mut _), GWL_STYLE) } as u32;
    style & WS_CAPTION.0 == WS_CAPTION.0 && style & WS_THICKFRAME.0 == 0
}

impl Host<'_> {
    /// `sizes` is empty for the usual ones.
    pub(super) fn looks(
        &mut self,
        tasks: &[Task],
        sizes: &[[u32; 2]],
        answer: &mut Map<String, Value>,
    ) -> Done<()> {
        self.app.settle()?;
        if let Some(text) = main_alone("The looks show", &self.app.windows()?) {
            note(answer, text);
        }
        let main = self.main_window()?;
        let usual = size(&main);
        let was_dark = compare::is_dark(&self.app.picture(None)?.frame);
        let sizes = match sizes {
            [] if is_fixed(&main) => {
                note(answer, "Only one size: this window cannot be resized");
                vec![usual]
            }
            [] => [(2, 3), (1, 1), (3, 2)]
                .map(|(times, by)| usual.map(|side| side * times / by))
                .into(),
            given => given.to_vec(),
        };
        let mut looks = Vec::new();
        let themes = self.themes(was_dark, answer)?;
        let mut result = Ok(());
        for &dark in &themes {
            result = self.row(dark, &sizes, tasks, &mut looks, answer);
            if result.is_err() {
                break;
            }
        }
        if !matches!(result, Err(Trouble::Exited(_) | Trouble::Harm(_))) {
            // The size, and the theme after it.
            self.shared.set_busy("its size", 2 * HUNG);
            self.app.do_step(&resize(usual))?;
            if themes.len() > 1 {
                self.app.step(&theme(was_dark))?;
            }
        }
        self.tell(&looks, answer);
        result
    }

    fn main_window(&mut self) -> Done<Window> {
        let main = self.app.windows()?.into_iter().next();
        main.ok_or_else(|| Trouble::Failed("The app shows no window".into()))
    }

    /// Both, if the app can show both by itself.
    fn themes(&mut self, dark: bool, answer: &mut Map<String, Value>) -> Done<Vec<Option<bool>>> {
        const WHY: &str = "Light and dark are left out";
        if !self.app.is_inside() {
            note(
                answer,
                format!("{WHY}: from outside, Windows changes them only for all apps at once"),
            );
            return Ok(vec![None]);
        }
        let result = self.app.step(&theme(!dark));
        let changed = match result {
            Ok(_) => compare::is_dark(&self.app.picture(None)?.frame) != dark,
            Err(Trouble::Failed(_)) => {
                note(
                    answer,
                    format!("{WHY}: the app's driver does not handle Action::Theme"),
                );
                return Ok(vec![None]);
            }
            Err(trouble) => return Err(trouble),
        };
        if !changed {
            self.app.step(&theme(dark))?;
            note(
                answer,
                format!("{WHY}: the app took the other theme, but looks no different"),
            );
            return Ok(vec![None]);
        }
        Ok(vec![Some(false), Some(true)])
    }

    /// All sizes in one theme.
    fn row(
        &mut self,
        dark: Option<bool>,
        sizes: &[[u32; 2]],
        tasks: &[Task],
        looks: &mut Vec<Look>,
        answer: &mut Map<String, Value>,
    ) -> Done<()> {
        if let Some(dark) = dark {
            self.app.step(&theme(dark))?;
        }
        let mut seen = Vec::new();
        for wanted in sizes {
            self.shared.set_busy("its size", 2 * HUNG);
            self.app.do_step(&resize(*wanted))?;
            let now = size(&self.main_window()?);
            if seen.contains(&now) {
                let [[width, height], [stays, at]] = [*wanted, now];
                let text = format!("{width}x{height} is left out: the window stays {stays}x{at}");
                if dark != Some(true) {
                    note(answer, text);
                }
                continue;
            }
            seen.push(now);
            let mut label = format!("{}x{}", now[0], now[1]);
            if let Some(dark) = dark {
                label.push_str(if dark { " dark" } else { " light" });
            }
            let mut told = Map::new();
            let done = self.do_tasks(tasks, &mut told);
            for problem in texts(&told, "problems") {
                fail(answer, format!("At {label}: {problem}"));
            }
            if let Some(code) = done.exited {
                return Err(Trouble::Exited(code));
            }
            match done.trouble {
                Some(Trouble::Failed(cause)) => {
                    fail(
                        answer,
                        format!("At {label}: {}: {cause}", tasks[done.place]),
                    );
                }
                Some(trouble) => return Err(trouble),
                None => {}
            }
            self.shared.set_busy("a look at it", HUNG);
            let windows = self.app.windows()?;
            let controls = self.app.controls()?;
            let shot = self.app.picture(None)?;
            let mut about = Map::new();
            let fine = accept(&shot.trust, &mut about);
            for text in texts(&about, "notes") {
                note(answer, format!("{label}: {text}"));
            }
            let at = Placement {
                window: 0,
                x: 0,
                y: 0,
                visible: true,
            };
            let whole = Area::of(shot.frame.size(), at);
            looks.push(Look {
                label,
                image: fine.then(|| Image::cut(&shot.frame, at, whole)),
                starts_row: seen.len() == 1,
                hints: hints::find(&controls, &windows, Some(&shot)),
            });
        }
        Ok(())
    }

    fn tell(&mut self, looks: &[Look], answer: &mut Map<String, Value>) {
        let labels: Vec<_> = looks.iter().map(|look| look.label.as_str()).collect();
        answer.insert("looks".into(), json!(labels));
        let pictures: Vec<_> = looks
            .iter()
            .filter_map(|look| Some((look.label.clone(), look.starts_row, look.image.clone()?)))
            .collect();
        let saved = sheets(&pictures).and_then(|sheets| {
            let mut paths = Vec::new();
            for sheet in sheets {
                self.number += 1;
                let path = self.shared.folder.join(format!("{}.png", self.number));
                std::fs::write(&path, sheet.png()?)?;
                paths.push(json!({ "picture": path.to_string_lossy() }));
            }
            Ok(paths)
        });
        match saved {
            Ok(paths) => {
                answer.insert("pictures".into(), paths.into());
            }
            Err(cause) => fail(answer, format!("Cannot save the picture: {cause}")),
        }
        // Each once, with the looks it was seen in.
        let mut all: Vec<(&hints::Hint, Vec<&str>)> = Vec::new();
        for look in looks {
            for hint in &look.hints {
                match all.iter_mut().find(|(other, _)| other.key == hint.key) {
                    Some((_, labels)) => labels.push(&look.label),
                    None => all.push((hint, vec![&look.label])),
                }
            }
        }
        let texts = all.into_iter().map(|(hint, labels)| {
            if labels.len() == looks.len() {
                hint.text.clone()
            } else {
                format!("{} (at {})", hint.text, labels.join(", "))
            }
        });
        hints::add_to(answer, texts.collect(), 2 * hints::MOST);
    }
}
