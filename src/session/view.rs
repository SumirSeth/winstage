//! What a person would see of the app: all of its open windows in one
//! picture, each at its place, and which of them the picture lacks.
//!
//! A kept picture, `same:`, `looks` and the hints that measure pixels are
//! about the main window alone, whatever is open in front of it.

use serde_json::{Map, Value, json};
use winstage::{Control, Frame, Rect};

use crate::way::{Shot, Trust, Window};

/// The windows as they were captured, one by one.
pub struct View {
    pub main: Shot,
    pub window: Option<Window>,
    pub others: Vec<(Window, Result<Shot, String>)>,
}

/// One picture of all of them.
pub struct Picture {
    /// `None` if no window gave one that can be shown.
    pub frame: Option<Frame>,
    /// The windows in it, by name, if more than one is open.
    pub shows: Vec<String>,
    /// Those that are open and not in it, and why.
    pub lacks: Vec<(String, String)>,
    pub notes: Vec<String>,
    main: isize,
    /// Where each window begins in it, by its handle.
    places: Vec<(isize, [i32; 2])>,
}

/// Behind and between the windows.
const GROUND: [u8; 4] = [0x80, 0x80, 0x80, 0xff];
/// Windows that lie further apart do not go into one picture.
const LONGEST: i64 = 8192;

pub fn not_whole(reason: &str) -> String {
    format!("The picture is not whole: {reason}")
}

impl View {
    pub fn compose(self) -> Picture {
        let mut notes = Vec::new();
        if let Trust::Partial(reason) = &self.main.trust {
            notes.push(not_whole(reason));
        }
        let main = self.window.as_ref().map_or(0, |window| window.handle);
        if self.others.is_empty() {
            let problem = self.main.trust.problem();
            notes.extend(problem.map(Into::into));
            return Picture {
                frame: problem.is_none().then_some(self.main.frame),
                shows: Vec::new(),
                lacks: Vec::new(),
                notes,
                main,
                places: vec![(main, [0, 0])],
            };
        }
        let mut shown: Vec<(Window, Frame)> = Vec::new();
        let mut lacks = Vec::new();
        let mut whole: Option<[i64; 4]> = None;
        let first = self.window.map(|window| (window, Ok(self.main)));
        for (window, shot) in first.into_iter().chain(self.others) {
            let name = window.label();
            let shot = match shot {
                Ok(shot) => shot,
                Err(why) => {
                    lacks.push((name, why));
                    continue;
                }
            };
            if let Some(problem) = shot.trust.problem() {
                let why = problem.strip_prefix("No picture: ").unwrap_or(problem);
                lacks.push((name, why.into()));
                continue;
            }
            if let Trust::Partial(reason) = &shot.trust
                && window.handle != main
            {
                notes.push(format!("The picture of \"{name}\" is not whole: {reason}"));
            }
            // A person does not see it either.
            if shot
                .frame
                .bgra()
                .iter()
                .skip(3)
                .step_by(4)
                .all(|&alpha| alpha == 0)
            {
                continue;
            }
            let [width, height] = shot.frame.size().map(i64::from);
            let [left, top] = [window.bounds.x, window.bounds.y].map(i64::from);
            let mut all = [left, top, left + width, top + height];
            if let Some(whole) = whole {
                all = [
                    all[0].min(whole[0]),
                    all[1].min(whole[1]),
                    all[2].max(whole[2]),
                    all[3].max(whole[3]),
                ];
            }
            if all[2] - all[0] > LONGEST.max(width) || all[3] - all[1] > LONGEST.max(height) {
                lacks.push((name, "it is too far from the others".into()));
                continue;
            }
            whole = Some(all);
            shown.push((window, shot.frame));
        }
        let shows = shown.iter().map(|(window, _)| window.label()).collect();
        let origin = whole.map_or([0, 0], |all| [all[0] as i32, all[1] as i32]);
        let at = |window: &Window| [window.bounds.x - origin[0], window.bounds.y - origin[1]];
        let places = shown.iter().map(|(window, _)| (window.handle, at(window)));
        let places = places.collect();
        // Those in front cover the others.
        shown.sort_by_key(|(window, _)| std::cmp::Reverse(window.behind));
        let frame = whole.and_then(|all| {
            let size = [all[2] - all[0], all[3] - all[1]].map(|side| side as usize);
            let mut pixels = GROUND.repeat(size[0] * size[1]);
            for (window, frame) in &shown {
                lay(
                    &mut pixels,
                    size[0],
                    frame,
                    at(window).map(|side| side as usize),
                );
            }
            let dpi = shown.first()?.1.dpi();
            Frame::from_bgra(size[0] as u32, size[1] as u32, dpi, pixels).ok()
        });
        Picture {
            frame,
            shows,
            lacks,
            notes,
            main,
            places,
        }
    }
}

/// Lays a window over what is there.
fn lay(pixels: &mut [u8], width: usize, frame: &Frame, [left, top]: [usize; 2]) {
    let row = frame.size()[0] as usize * 4;
    for (y, from) in frame.bgra().chunks_exact(row).enumerate() {
        let start = ((top + y) * width + left) * 4;
        let to = pixels[start..start + row].as_chunks_mut::<4>().0;
        for (to, from) in to.iter_mut().zip(from.as_chunks::<4>().0) {
            let alpha = u32::from(from[3]);
            for part in 0..3 {
                let mixed = u32::from(from[part]) * alpha + u32::from(to[part]) * (255 - alpha);
                to[part] = (mixed / 255) as u8;
            }
        }
    }
}

impl Picture {
    /// Nothing that is open is missing in it.
    pub fn is_whole(&self) -> bool {
        self.frame.is_some() && self.lacks.is_empty()
    }

    /// The controls of the windows in it, with their places in it.
    pub fn controls(&self, controls: &[Control]) -> Vec<Control> {
        let place = |control: &Control| {
            let window = control.state["window"]
                .as_i64()
                .map(|window| window as isize);
            let window = window.unwrap_or(self.main);
            self.places.iter().find(|(handle, _)| *handle == window)
        };
        let placed = controls.iter().filter_map(|control| {
            let [x, y] = place(control)?.1;
            let mut control = control.clone();
            let at = control.bounds;
            control.bounds = Rect::new(at.x + x, at.y + y, at.width, at.height);
            Some(control)
        });
        placed.collect()
    }

    /// Says in an answer which windows it shows, under these names.
    pub fn tell(&self, [shows, lacks]: [&str; 2], answer: &mut Map<String, Value>) {
        if !self.shows.is_empty() {
            answer.insert(shows.into(), json!(self.shows));
        }
        if !self.lacks.is_empty() {
            let lack = |(window, why): &(String, String)| json!({ "window": window, "why": why });
            let list: Vec<_> = self.lacks.iter().map(lack).collect();
            answer.insert(lacks.into(), json!(list));
        }
    }

    /// Why there is none, in one sentence.
    pub fn problem(&self) -> String {
        let lacks = self.lacks.iter();
        let lacks: Vec<_> = lacks
            .map(|(name, why)| format!("\"{name}\": {why}"))
            .collect();
        match lacks.is_empty() {
            true => self.notes.join(". "),
            false => format!("No picture of {}", lacks.join("; ")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [0, 0, 255, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];

    fn window(handle: isize, title: &str, place: [i32; 4], behind: usize) -> Window {
        Window {
            handle,
            title: title.into(),
            class: "app".into(),
            bounds: Rect::new(place[0], place[1], place[2] as u32, place[3] as u32),
            foreground: false,
            enabled: true,
            behind,
            owner: None,
        }
    }

    fn shot(window: &Window, colour: [u8; 4], trust: Trust) -> Shot {
        let [width, height] = [window.bounds.width, window.bounds.height];
        let pixels = colour.repeat((width * height) as usize);
        let frame = Frame::from_bgra(width, height, [96.0; 2], pixels).unwrap();
        Shot { frame, trust }
    }

    fn view(others: Vec<(Window, Result<Shot, String>)>) -> View {
        let main = window(1, "Notes", [100, 100, 10, 8], 5);
        View {
            main: shot(&main, RED, Trust::Good),
            window: Some(main),
            others,
        }
    }

    fn pixel(picture: &Picture, x: usize, y: usize) -> [u8; 4] {
        let frame = picture.frame.as_ref().unwrap();
        let at = (y * frame.size()[0] as usize + x) * 4;
        frame.bgra()[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn a_dialog_stands_in_front_of_the_main_window_at_its_place() {
        // It reaches out to the left and below.
        let dialog = window(2, "Confirm", [98, 104, 6, 6], 0);
        let picture = view(vec![(dialog.clone(), Ok(shot(&dialog, BLUE, Trust::Good)))]).compose();
        assert_eq!(picture.frame.as_ref().unwrap().size(), [12, 10]);
        assert_eq!(pixel(&picture, 0, 0), GROUND);
        assert_eq!(pixel(&picture, 2, 0), RED);
        assert_eq!(pixel(&picture, 0, 4), BLUE);
        assert_eq!(pixel(&picture, 5, 9), BLUE);
        assert_eq!(pixel(&picture, 6, 4), RED);
        assert_eq!(picture.shows, ["Notes", "Confirm"]);
        assert!(picture.is_whole() && picture.notes.is_empty());
        // One that is behind the main window is covered by it.
        let behind = Window {
            behind: 9,
            ..dialog
        };
        let picture = view(vec![(behind.clone(), Ok(shot(&behind, BLUE, Trust::Good)))]).compose();
        assert_eq!(pixel(&picture, 2, 4), RED);
        assert_eq!(pixel(&picture, 1, 4), BLUE);
    }

    #[test]
    fn controls_move_with_their_window() {
        let dialog = window(2, "Confirm", [98, 104, 6, 6], 0);
        let picture = view(vec![(dialog.clone(), Ok(shot(&dialog, BLUE, Trust::Good)))]).compose();
        let at = Rect::new(1, 2, 3, 3);
        let control = |id: &str, state| Control::new(id, "button", id, at).state(state);
        let controls = [
            control("save", json!({})),
            control("ok", json!({ "window": 2 })),
            control("lost", json!({ "window": 3 })),
        ];
        let placed = picture.controls(&controls);
        let places: Vec<_> = placed.iter().map(|one| (&one.id[..], one.bounds)).collect();
        assert_eq!(
            places,
            [
                ("save", Rect::new(3, 2, 3, 3)),
                ("ok", Rect::new(1, 6, 3, 3))
            ]
        );
    }

    #[test]
    fn what_is_not_in_the_picture_is_said() {
        let blank = window(2, "Chart", [104, 100, 4, 4], 0);
        let far = window(3, "Far", [20_000, 100, 4, 4], 1);
        let gone = window(4, "", [100, 100, 4, 4], 2);
        // Windows of some toolkits are there and show nothing.
        let clear = window(5, "Clear", [100, 100, 4, 4], 3);
        let shots = [
            (blank.clone(), Ok(shot(&blank, BLUE, Trust::Blank))),
            (far.clone(), Ok(shot(&far, BLUE, Trust::Good))),
            (gone, Err("it has closed".into())),
            (clear.clone(), Ok(shot(&clear, [0; 4], Trust::Good))),
        ];
        let picture = view(shots.into()).compose();
        assert_eq!(picture.shows, ["Notes"]);
        let lacks: Vec<_> = picture.lacks.iter().map(|(name, _)| &name[..]).collect();
        assert_eq!(lacks, ["Chart", "Far", "a 4x4 window without a title"]);
        assert!(!picture.is_whole());
        assert_eq!(picture.frame.as_ref().unwrap().size(), [10, 8]);
        assert_eq!(pixel(&picture, 5, 0), RED);
        let mut answer = Map::new();
        picture.tell(["shows", "lacks"], &mut answer);
        assert_eq!(answer["shows"], json!(["Notes"]));
        assert!(
            answer["lacks"][0]["why"]
                .as_str()
                .unwrap()
                .contains("blank")
        );
    }

    #[test]
    fn a_dialog_is_shown_also_if_the_main_window_cannot_be() {
        let dialog = window(2, "Confirm", [102, 104, 6, 6], 0);
        let mut view = view(vec![(dialog.clone(), Ok(shot(&dialog, BLUE, Trust::Good)))]);
        view.main.trust = Trust::Blank;
        let picture = view.compose();
        assert_eq!(picture.frame.as_ref().unwrap().size(), [6, 6]);
        assert_eq!(picture.shows, ["Confirm"]);
        assert_eq!(picture.lacks[0].0, "Notes");
        // The controls of the main window have no place in it.
        let save = Control::new("save", "button", "", Rect::new(0, 0, 1, 1));
        assert!(picture.controls(&[save]).is_empty());
    }

    #[test]
    fn one_window_alone_is_its_own_picture() {
        let picture = view(Vec::new()).compose();
        assert_eq!(picture.frame.as_ref().unwrap().size(), [10, 8]);
        assert!(picture.shows.is_empty() && picture.is_whole());
        let mut blank = view(Vec::new());
        blank.main.trust = Trust::Blank;
        let picture = blank.compose();
        assert!(picture.frame.is_none() && picture.problem().starts_with("No picture"));
    }
}
