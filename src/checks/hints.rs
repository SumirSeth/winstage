//! What is probably wrong with how a window looks. Everything here is
//! measured: in the list of controls and in the picture. What cannot be told
//! is left out, because a wrong hint costs an agent more than a missing one.

use windows::{
    Win32::Graphics::Gdi::{ANTIALIASED_QUALITY, CLEARTYPE_QUALITY},
    core::{PCWSTR, w},
};
use winstage::{Control, Frame, Rect};

use crate::{
    cli::image::{Area, draw_text},
    way::{Shot, Window},
};

/// More than these are counted, not listed.
pub const MOST: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    /// To know it again: what is wrong, and with which control.
    pub key: String,
    pub text: String,
}

const USED: [&str; 14] = [
    "button",
    "checkbox",
    "radio",
    "link",
    "edit",
    "textbox",
    "combobox",
    "slider",
    "spinner",
    "tab",
    "switch",
    "toggle",
    "input",
    "searchbox",
];

fn is_used(control: &Control) -> bool {
    USED.contains(&control.role.as_str())
}

fn is_text(control: &Control) -> bool {
    ["text", "label"].contains(&control.role.as_str()) && !control.name.trim().is_empty()
}

fn area(rect: Rect) -> Area {
    Area::new(
        rect.x.into(),
        rect.y.into(),
        rect.width.into(),
        rect.height.into(),
    )
}

fn size(area: Area) -> i64 {
    area.width * area.height
}

/// All there are, the most serious first.
pub fn find(controls: &[Control], windows: &[Window], shot: Option<&Shot>) -> Vec<Hint> {
    let mut found: Vec<(u8, Hint)> = Vec::new();
    let mut add = |rank: u8, kind: &str, control: &Control, text: String| {
        let hint = Hint {
            key: format!("{kind}:{}", control.id),
            text: format!("{} {text}", control.id),
        };
        found.push((rank, hint));
    };
    let frame = shot
        .filter(|shot| shot.trust.is_good())
        .map(|shot| &shot.frame);
    let shown = |control: &&Control| control.state["offscreen"] != true;
    let window_of = |control: &Control| control.state["window"].as_i64();
    // The same coordinates as those of the controls.
    let limits = |control: &Control| match window_of(control) {
        None => shot.map(|shot| shot.frame.size()).or(windows
            .first()
            .map(|main| [main.bounds.width, main.bounds.height])),
        Some(handle) => windows
            .iter()
            .find(|window| window.handle as i64 == handle)
            .map(|window| [window.bounds.width, window.bounds.height]),
    };
    let listed: Vec<_> = controls.iter().filter(shown).collect();
    for control in &listed {
        if !is_used(control) && !is_text(control) {
            continue;
        }
        let bounds = area(control.bounds);
        if size(bounds) == 0 {
            if is_used(control) {
                add(
                    3,
                    "size",
                    control,
                    format!("has no size: {}", sides(control.bounds)),
                );
            }
            continue;
        }
        let Some([width, height]) = limits(control) else {
            continue;
        };
        let seen = bounds.intersect(Area::new(0, 0, width.into(), height.into()));
        if size(seen) == 0 {
            // Some apps make a window smaller to put a part of it away, and
            // Windows still calls the labels in it visible.
            if !is_used(control) {
                continue;
            }
            add(
                0,
                "outside",
                control,
                format!("is outside the window, at {},{}", bounds.x, bounds.y),
            );
        } else if control.state["scroll_for_rest"] != true {
            // A pixel or two belong to a border.
            let lost = [bounds.width - seen.width, bounds.height - seen.height];
            let part = |lost: i64, whole: i64| lost > 2 && lost * 20 > whole;
            if part(lost[0], bounds.width) || part(lost[1], bounds.height) {
                let share = 100 - size(seen) * 100 / size(bounds);
                add(
                    0,
                    "outside",
                    control,
                    format!(
                        "is cut off by the edge of the window: {}% of it",
                        share.max(1)
                    ),
                );
            }
        }
    }
    for (index, one) in listed.iter().enumerate() {
        for other in &listed[index + 1..] {
            // The cheapest first: there may be thousands.
            if size(area(one.bounds).intersect(area(other.bounds))) > 0
                && window_of(one) == window_of(other)
                && let Some(shared) = overlap(one, other, frame)
            {
                let on = format!(
                    "and {} overlap by {}x{}",
                    other.id, shared.width, shared.height
                );
                add(1, "overlap", one, on);
            }
        }
    }
    if let Some(frame) = frame {
        for control in listed.iter().filter(|control| window_of(control).is_none()) {
            if control.state["enabled"] == false || control.name.trim().is_empty() {
                continue;
            }
            if let Some(missing) = cut_text(frame, control) {
                add(2, "cut", control, missing);
            }
            if let Some(weak) = contrast(frame, control) {
                add(2, "contrast", control, weak);
            }
        }
    }
    let nameless: Vec<_> = listed
        .iter()
        .filter(|control| {
            is_used(control) && control.name.trim().is_empty() && size(area(control.bounds)) > 0
        })
        .map(|control| control.id.as_str())
        .collect();
    if !nameless.is_empty() {
        let some = nameless[..nameless.len().min(4)].join(", ");
        let more = match nameless.len() {
            count @ 5.. => format!(" and {} more", count - 4),
            _ => String::new(),
        };
        let have = if nameless.len() == 1 { "has" } else { "have" };
        let hint = Hint {
            key: format!("name:{}", nameless.join(",")),
            text: format!("{some}{more} {have} no name, so a screen reader cannot say what it is"),
        };
        found.push((4, hint));
    }
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, hint)| hint).collect()
}

fn sides(rect: Rect) -> String {
    format!("{}x{}", rect.width, rect.height)
}

/// Two controls that share a part, where neither is inside the other.
fn overlap(one: &Control, other: &Control, frame: Option<&Frame>) -> Option<Area> {
    let (a, b) = (area(one.bounds), area(other.bounds));
    let shared = a.intersect(b);
    let both_used = is_used(one) && is_used(other);
    let with_text = (is_text(one) || is_used(one)) && (is_text(other) || is_used(other));
    if !with_text || shared.width < 4 || shared.height < 4 || shared == a || shared == b {
        return None;
    }
    if size(shared) * 100 < size(a).min(size(b)) * 15 {
        return None;
    }
    // The box of a label is often larger than its text. Only what is drawn there counts.
    if !both_used {
        let frame = frame?;
        let ink = |text: &Control| {
            let place = area(text.bounds);
            let ink = Ink::of(frame, place)?;
            let end = place.x + ink.right + 1;
            Some(Area::new(
                place.x + ink.left,
                place.y,
                end - place.x - ink.left,
                place.height,
            ))
        };
        for (text, rival) in [(one, b), (other, a)] {
            if !is_text(text) {
                continue;
            }
            // Ink within its own box may be the other's. How long the text
            // should be tells them apart.
            let own = ink(text)?;
            let wide = expected_width(&text.name, own.height.min(14))?;
            let own = Area::new(own.x, own.y, own.width.min(wide), own.height);
            if own.intersect(rival).width < 4 {
                return None;
            }
        }
    }
    Some(shared)
}

/// The part of a picture that differs from the colour around it.
struct Ink {
    left: i64,
    right: i64,
    /// Top and bottom of each line, with what lies between them.
    lines: Vec<(i64, i64)>,
}

fn pixel(frame: &Frame, x: i64, y: i64) -> [u8; 3] {
    let at = (y as usize * frame.size()[0] as usize + x as usize) * 4;
    [frame.bgra()[at], frame.bgra()[at + 1], frame.bgra()[at + 2]]
}

/// The colour most pixels of the place have.
fn ground(frame: &Frame, place: Area) -> [u8; 3] {
    let mut counts = std::collections::HashMap::new();
    for y in place.y..place.y + place.height {
        for x in place.x..place.x + place.width {
            *counts.entry(pixel(frame, x, y)).or_insert(0u32) += 1;
        }
    }
    let most = counts
        .into_iter()
        .max_by_key(|(color, count)| (*count, *color));
    most.map_or([0; 3], |(color, _)| color)
}

fn apart(a: [u8; 3], b: [u8; 3]) -> u8 {
    a.iter()
        .zip(b)
        .map(|(a, b)| a.abs_diff(b))
        .max()
        .unwrap_or(0)
}

impl Ink {
    /// `None` if the place is not whole in the picture, or empty.
    fn of(frame: &Frame, place: Area) -> Option<Self> {
        let whole = Area::new(0, 0, frame.size()[0].into(), frame.size()[1].into());
        if place.intersect(whole) != place || size(place) == 0 || size(place) > 400_000 {
            return None;
        }
        let ground = ground(frame, place);
        let is_ink = |x: i64, y: i64| apart(pixel(frame, place.x + x, place.y + y), ground) > 40;
        let (mut left, mut right) = (place.width, -1);
        let mut lines: Vec<(i64, i64)> = Vec::new();
        for y in 0..place.height {
            let mut any = false;
            for x in (0..place.width).filter(|&x| is_ink(x, y)) {
                any = true;
                left = left.min(x);
                right = right.max(x);
            }
            match lines.last_mut() {
                Some(line) if any && line.1 + 1 >= y => line.1 = y,
                _ if any => lines.push((y, y)),
                _ => {}
            }
        }
        (right >= 0).then_some(Self { left, right, lines })
    }
}

/// How wide a text is in the usual font of Windows when its letters, from the
/// highest to the lowest pixel, are this high.
fn expected_width(text: &str, height: i64) -> Option<i64> {
    const LARGE: i32 = 40;
    let length = text.chars().count();
    if length == 0 || length > 120 || height <= 0 {
        return None;
    }
    let size = [length as u32 * LARGE as u32 + 20, 80];
    let image = draw_text(text, size, LARGE, ANTIALIASED_QUALITY, w!("Segoe UI")).ok()?;
    let frame = Frame::from_bgra(image.width, image.height, [96.0; 2], image.bgra).ok()?;
    let ink = Ink::of(&frame, Area::new(0, 0, size[0].into(), size[1].into()))?;
    let high = ink.lines.last()?.1 - ink.lines.first()?.0 + 1;
    Some((ink.right - ink.left + 1) * height / high)
}

/// Text in another font of the same kind reaches this, and an icon or another
/// word does not.
const ALIKE: f64 = 0.6;

/// How much what is drawn looks like a part of this text, from 0 to 1. The name
/// of a control is not always written on it: a button may show an icon, or a
/// shorter word. So the first letters are laid over the text in the usual
/// fonts of Windows, at every place in it.
fn likeness(frame: &Frame, place: Area, ink: &Ink, text: &str) -> f64 {
    const FONTS: [PCWSTR; 3] = [w!("Segoe UI"), w!("Tahoma"), w!("Microsoft Sans Serif")];
    let Some(&(top, bottom)) = ink
        .lines
        .iter()
        .find(|(top, bottom)| (4..36).contains(&(bottom - top)))
    else {
        return 0.0;
    };
    let high = (bottom - top + 1) as usize;
    let wide = ((ink.right - ink.left + 1) as usize).min(high * 6);
    // Large letters need no look at every pixel.
    let step = (high / 12).max(1);
    let ground = ground(frame, place);
    let drawn: Vec<bool> = (0..high * wide)
        .map(|at| {
            let x = place.x + ink.left + (at % wide) as i64;
            let y = place.y + top + (at / wide) as i64;
            apart(pixel(frame, x, y), ground) > 60
        })
        .collect();
    let rows = || (0..high).step_by(step);
    let columns = || (0..wide).step_by(step);
    let all = (rows().count() * columns().count()) as f64;
    let is_dark = |line: usize| columns().filter(|at| drawn[line * wide + at]).count();
    let dark = rows().map(is_dark).sum::<usize>() as f64;
    let mut best = 0.0f64;
    for font in FONTS {
        // The highest letter may be in the part that is not shown.
        for size in (high as i32..=high as i32 * 7 / 4).step_by(step) {
            let length = text.chars().count() as u32;
            let canvas = [length * size as u32 + 20, size as u32 * 2];
            let Ok(image) = draw_text(text, canvas, size, CLEARTYPE_QUALITY, font) else {
                return best;
            };
            let [width, height] = [image.width as usize, image.height as usize];
            let letters: Vec<bool> = image.bgra.chunks(4).map(|pixel| pixel[1] > 90).collect();
            let row = |y: usize| &letters[y * width..(y + 1) * width];
            let filled = |y: &usize| row(*y).contains(&true);
            let (Some(first), Some(last)) =
                ((0..height).find(filled), (0..height).rev().find(filled))
            else {
                continue;
            };
            let end = (first..=last)
                .filter_map(|y| row(y).iter().rposition(|&ink| ink))
                .max()
                .unwrap_or(0);
            for y in (first.saturating_sub(1)..(last + 2).saturating_sub(high).max(first + 1))
                .step_by(step)
            {
                for x in (0..(end + 1).saturating_sub(wide * 9 / 10)).step_by(step) {
                    let (mut both, mut other) = (0u32, 0u32);
                    for line in rows().take_while(|line| y + line < height) {
                        let part = &row(y + line)[x..(x + wide).min(width)];
                        for at in columns().filter(|&at| part.get(at) == Some(&true)) {
                            other += 1;
                            both += u32::from(drawn[line * wide + at]);
                        }
                    }
                    // The correlation of the two, so that ink alone is no likeness.
                    let (both, other) = (f64::from(both), f64::from(other));
                    let spread = dark * (all - dark) * other * (all - other);
                    if spread > 0.0 {
                        best = best.max((all * both - dark * other) / spread.sqrt());
                    }
                }
            }
        }
    }
    best
}

/// Text that needs clearly more room than its control has, and that ends
/// where the room does.
fn cut_text(frame: &Frame, control: &Control) -> Option<String> {
    let bounds = area(control.bounds);
    // Others have pictures, arrows and boxes next to their text.
    let border = match control.role.as_str() {
        "text" | "label" => 0,
        "button" => 5,
        _ => return None,
    };
    let place = Area::new(
        bounds.x + border,
        bounds.y + border.min(bounds.height / 5),
        bounds.width - 2 * border,
        bounds.height - 2 * border.min(bounds.height / 5),
    );
    if place.width < 8 || place.height < 5 {
        return None;
    }
    let ink = Ink::of(frame, place)?;
    let line = ink
        .lines
        .iter()
        .map(|(top, bottom)| bottom - top + 1)
        .max()?;
    let wide = ink.right - ink.left + 1;
    // A picture, not letters.
    if !(5..=60).contains(&line) || wide < 2 * line {
        return None;
    }
    let needed = expected_width(&control.name, line)?;
    let room = place.width * ink.lines.len() as i64;
    let to_the_end = place.width - 1 - ink.right <= line;
    let missing = needed * 100 > room * 130;
    let written = missing && to_the_end && likeness(frame, place, &ink, &control.name) >= ALIKE;
    written.then(|| {
        let shown = (wide * ink.lines.len() as i64 * 100 / needed).clamp(1, 95);
        format!(
            "has its text cut off: about {shown}% of it is shown, in {} px",
            bounds.width
        )
    })
}

/// Text that is hard to tell from what is behind it.
fn contrast(frame: &Frame, control: &Control) -> Option<String> {
    /// The least that the accessibility rules allow for large text. Small text
    /// should have 4.5, but thin letters never reach their full colour.
    const LEAST: f64 = 2.5;
    let bounds = area(control.bounds);
    let border = match control.role.as_str() {
        "text" | "label" | "link" => 0,
        "button" | "tab" => 5,
        _ => return None,
    };
    let place = Area::new(
        bounds.x + border,
        bounds.y + border,
        bounds.width - 2 * border,
        bounds.height - 2 * border,
    );
    let whole = Area::new(0, 0, frame.size()[0].into(), frame.size()[1].into());
    if place.width < 12
        || place.height < 6
        || place.intersect(whole) != place
        || size(place) > 400_000
    {
        return None;
    }
    let ground = ground(frame, place);
    let (mut best, mut letters) = (1.0f64, 0);
    for y in place.y..place.y + place.height {
        for x in place.x..place.x + place.width {
            let color = pixel(frame, x, y);
            if apart(color, ground) > 6 {
                letters += 1;
                best = best.max(ratio(color, ground));
            }
        }
    }
    // Too little to be the text: a line, or nothing. Too much: a picture or a gradient.
    let length = control
        .name
        .chars()
        .filter(|letter| letter.is_alphanumeric())
        .count() as i64;
    if length < 2 || letters < 6 * length.min(20) || letters * 2 > size(place) {
        return None;
    }
    (best < LEAST)
        .then(|| format!("is hard to read: a contrast of {best:.1} to 1, and text needs 4.5"))
}

/// The contrast of two colours as the accessibility rules (WCAG 2) count it.
fn ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let light = |color: [u8; 3]| {
        let part = |value: u8| {
            let value = f64::from(value) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.0722 * part(color[0]) + 0.7152 * part(color[1]) + 0.2126 * part(color[2])
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The first ones, and how many more there are.
pub fn add_to(
    answer: &mut serde_json::Map<String, serde_json::Value>,
    hints: Vec<String>,
    most: usize,
) {
    if hints.is_empty() {
        return;
    }
    if hints.len() > most {
        answer.insert("more_hints".into(), (hints.len() - most).into());
    }
    let first: Vec<_> = hints.into_iter().take(most).collect();
    answer.insert("hints".into(), first.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::way::Trust;
    use serde_json::json;

    const SIZE: [u32; 2] = [400, 200];

    struct Scene {
        bgra: Vec<u8>,
        controls: Vec<Control>,
    }

    impl Scene {
        fn new() -> Self {
            Self {
                bgra: [240, 240, 240, 255].repeat((SIZE[0] * SIZE[1]) as usize),
                controls: Vec::new(),
            }
        }

        fn add(&mut self, id: &str, role: &str, name: &str, bounds: Rect) -> &mut Self {
            self.controls.push(Control::new(id, role, name, bounds));
            self
        }

        /// Draws the text of a control of this place, which cuts it.
        fn draw(&mut self, text: &str, place: Rect, letters: [u8; 3]) -> &mut Self {
            let size = [place.width, place.height];
            let mask = draw_text(text, size, 15, CLEARTYPE_QUALITY, w!("Segoe UI")).unwrap();
            for y in 0..place.height {
                for x in 0..place.width {
                    let from = ((y * place.width + x) * 4) as usize;
                    let at = ((y + place.y as u32) * SIZE[0] + x + place.x as u32) as usize * 4;
                    for (part, letter) in letters.into_iter().enumerate() {
                        let ink = i32::from(mask.bgra[from + part]);
                        let ground = i32::from(self.bgra[at + part]);
                        let mixed = ground + (i32::from(letter) - ground) * ink / 255;
                        self.bgra[at + part] = mixed as u8;
                    }
                }
            }
            self
        }

        fn hints_with(&self, trust: Trust) -> Vec<String> {
            let shot = Shot {
                frame: Frame::from_bgra(SIZE[0], SIZE[1], [96.0; 2], self.bgra.clone()).unwrap(),
                trust,
            };
            let found = find(&self.controls, &[], Some(&shot));
            found.into_iter().map(|hint| hint.text).collect()
        }

        fn hints(&self) -> Vec<String> {
            self.hints_with(Trust::Good)
        }
    }

    const BLACK: [u8; 3] = [0; 3];

    #[test]
    fn a_tidy_window_gets_no_hint() {
        let mut scene = Scene::new();
        let label = Rect::new(20, 20, 160, 24);
        let button = Rect::new(20, 60, 90, 28);
        scene.draw("Your name, please:", label, BLACK);
        scene.draw("Save", Rect::new(48, 64, 40, 20), BLACK);
        scene.add("label", "text", "Your name, please:", label);
        scene.add("name", "edit", "Your name", Rect::new(190, 18, 150, 26));
        scene.add("save", "button", "Save", button);
        // Around them, on them and next to them.
        scene.add("group", "group", "", Rect::new(10, 10, 380, 180));
        scene.add("icon", "image", "", Rect::new(22, 62, 20, 20));
        scene.add("cancel", "button", "Cancel", Rect::new(110, 60, 90, 28));
        assert_eq!(scene.hints(), Vec::<String>::new());
    }

    #[test]
    fn what_reaches_out_of_the_window_is_found() {
        let mut scene = Scene::new();
        scene.add("half", "button", "Half", Rect::new(360, 20, 80, 30));
        scene.add("gone", "button", "Gone", Rect::new(500, 20, 80, 30));
        // A border, and labels that were put away on purpose.
        scene.add("edge", "button", "Edge", Rect::new(-1, 60, 80, 30));
        scene.add("away", "text", "Away", Rect::new(20, 500, 80, 30));
        let hints = scene.hints();
        assert_eq!(hints.len(), 2, "{hints:?}");
        assert!(hints.contains(&"half is cut off by the edge of the window: 50% of it".into()));
        assert!(hints.contains(&"gone is outside the window, at 500,20".into()));
        scene.controls[0].state = json!({ "scroll_for_rest": true });
        assert_eq!(scene.hints().len(), 1);
        scene.controls[0].state = json!({ "offscreen": true });
        assert_eq!(scene.hints().len(), 1);
    }

    #[test]
    fn thousands_of_controls_take_no_long_time() {
        let mut scene = Scene::new();
        for index in 0..3000 {
            let place = Rect::new(index % 100 * 4, index / 100 * 6, 4, 6);
            scene.add(&format!("row-{index}"), "text", "Row", place);
        }
        let start = std::time::Instant::now();
        scene.hints();
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }

    #[test]
    fn overlaps_count_only_where_they_show() {
        let mut scene = Scene::new();
        scene.add("ok", "button", "OK", Rect::new(20, 20, 80, 30));
        scene.add("no", "button", "No", Rect::new(70, 30, 80, 30));
        let hints = scene.hints();
        assert_eq!(hints, ["ok and no overlap by 30x20"]);
        // The box of a label reaches under the button, its text does not.
        let label = Rect::new(20, 100, 200, 24);
        let mut scene = Scene::new();
        scene.draw("Name", label, BLACK);
        scene.add("label", "text", "Name", label);
        scene.add("ok", "button", "OK", Rect::new(120, 98, 100, 30));
        assert_eq!(scene.hints(), Vec::<String>::new());
        scene.controls[1].bounds.x = 40;
        assert_eq!(scene.hints(), ["label and ok overlap by 100x24"]);
    }

    #[test]
    fn text_without_room_is_found_and_text_with_room_is_not() {
        let text = "Remember this for the next time";
        for (width, cut) in [(100, true), (140, true), (230, false), (300, false)] {
            let place = Rect::new(20, 20, width, 24);
            let mut scene = Scene::new();
            scene
                .draw(text, place, BLACK)
                .add("keep", "text", text, place);
            let hints = scene.hints();
            assert_eq!(hints.len(), usize::from(cut), "{width}: {hints:?}");
            assert!(
                !cut || hints[0].starts_with("keep has its text cut off"),
                "{hints:?}"
            );
        }
        // Two lines hold it.
        let place = Rect::new(20, 20, 120, 48);
        let mut scene = Scene::new();
        scene.draw("Remember this for", Rect::new(20, 20, 120, 24), BLACK);
        scene.draw("the next time", Rect::new(20, 44, 120, 24), BLACK);
        scene.add("keep", "text", text, place);
        assert_eq!(scene.hints(), Vec::<String>::new());
    }

    #[test]
    fn a_name_that_is_not_drawn_is_not_cut_off() {
        // A button with a round icon, as high as its letters would be, or with
        // another word. The name is for a screen reader.
        let place = Rect::new(20, 20, 44, 32);
        let scene = |drawn: &str| {
            let mut scene = Scene::new();
            if drawn.is_empty() {
                for (x, y) in (0..24).flat_map(|x| (0..20).map(move |y| (x, y))) {
                    let far = (x - 12) * (x - 12) + (y - 10) * (y - 10);
                    if (36..=100).contains(&far) {
                        let at = ((y + 26) * SIZE[0] as i32 + x + 32) as usize * 4;
                        scene.bgra[at..at + 3].fill(0);
                    }
                }
            } else {
                scene.draw(drawn, Rect::new(28, 26, 34, 24), BLACK);
            }
            let name = "Show the page of this project";
            scene.add("page", "button", name, place);
            scene.hints()
        };
        assert_eq!(scene(""), Vec::<String>::new());
        assert_eq!(scene("Web"), Vec::<String>::new());
        // The same button with its name on it, which has no room.
        let cut = scene("Show the page of this project");
        assert_eq!(cut.len(), 1, "{cut:?}");
        assert!(cut[0].starts_with("page has its text cut off"), "{cut:?}");
    }

    #[test]
    fn weak_contrast_is_measured() {
        let place = Rect::new(20, 20, 160, 24);
        let hints = |letters, state| {
            let mut scene = Scene::new();
            scene.draw("Last saved today", place, letters);
            scene.add("saved", "text", "Last saved today", place);
            scene.controls[0].state = state;
            scene.hints()
        };
        let weak = hints([200; 3], json!({}));
        assert!(
            weak[0].starts_with("saved is hard to read: a contrast of 1.5"),
            "{weak:?}"
        );
        assert!(hints([90; 3], json!({})).is_empty());
        assert!(hints([200; 3], json!({ "enabled": false })).is_empty());
    }

    #[test]
    fn a_picture_that_is_not_whole_gives_no_hint_about_what_is_in_it() {
        let place = Rect::new(20, 20, 100, 24);
        let mut scene = Scene::new();
        scene.draw("Remember this for the next time", place, BLACK);
        scene.add("keep", "text", "Remember this for the next time", place);
        assert_eq!(scene.hints().len(), 1);
        for trust in [Trust::Blank, Trust::Stale, Trust::Partial("".into())] {
            assert!(scene.hints_with(trust).is_empty());
        }
    }

    #[test]
    fn nameless_and_empty_controls_are_told_last_and_together() {
        let mut scene = Scene::new();
        for index in 0..6 {
            scene.add(
                &format!("b{index}"),
                "button",
                "",
                Rect::new(index * 40, 100, 30, 20),
            );
        }
        scene.add("flat", "button", "Flat", Rect::new(20, 20, 80, 0));
        scene.add("half", "button", "Half", Rect::new(380, 20, 80, 30));
        let hints = scene.hints();
        assert_eq!(hints.len(), 3, "{hints:?}");
        assert!(hints[0].starts_with("half"));
        assert_eq!(hints[1], "flat has no size: 80x0");
        assert!(hints[2].starts_with("b0, b1, b2, b3 and 2 more have no name"));
    }

    #[test]
    fn a_long_list_says_how_many_more() {
        let mut answer = serde_json::Map::new();
        add_to(&mut answer, Vec::new(), MOST);
        assert!(answer.is_empty());
        add_to(&mut answer, vec!["a".into(); MOST + 3], MOST);
        assert_eq!(answer["more_hints"], 3);
        assert_eq!(answer["hints"].as_array().unwrap().len(), MOST);
    }
}
