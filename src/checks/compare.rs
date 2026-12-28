//! Whether a window looks as it did when its picture was kept.
//!
//! What a person cannot see or does not mind is let pass: a colour off by two
//! levels, letters of the same shape with other coloured edges, and a text
//! cursor. All else counts, down to one pixel that moved.
//!
//! Some kinds of smoothing give letters other shapes, too. No measure tells
//! that from a changed letter, so it fails, and the reason says what it is.

use std::path::{Path, PathBuf};

use winstage::{Control, Frame, Placement, Rect, Result};

use crate::cli::image::{Area, Image, Panel, strip};

/// Colour levels that nobody sees.
const LEVELS: u8 = 2;
/// Pixels closer than this belong to the same place.
const CELL: u32 = 16;

/// The places that differ, each with how many pixels do.
fn places(kept: &Frame, now: &Frame, controls: &[Control]) -> Vec<(Rect, usize)> {
    let [width, height] = now.size();
    let mut marks = marks(kept, now);
    forgive_cursor(kept, now, controls, &mut marks);
    let columns = width.div_ceil(CELL) as usize;
    let rows = height.div_ceil(CELL) as usize;
    // Pixels counted by cell, and cells that touch joined.
    let mut cells: Vec<Option<(Rect, usize)>> = vec![None; columns * rows];
    for (index, _) in marks.iter().enumerate().filter(|(_, mark)| **mark) {
        let (x, y) = (index as u32 % width, index as u32 / width);
        let cell = &mut cells[(y / CELL) as usize * columns + (x / CELL) as usize];
        let here = Rect::new(x as i32, y as i32, 1, 1);
        let (area, count) = cell.unwrap_or((here, 0));
        *cell = Some((join(area, here), count + 1));
    }
    let mut places = Vec::new();
    for start in 0..cells.len() {
        let Some(mut place) = cells[start].take() else {
            continue;
        };
        let mut left = vec![start];
        while let Some(cell) = left.pop() {
            let (column, row) = (cell % columns, cell / columns);
            for row in row.saturating_sub(1)..(row + 2).min(rows) {
                for column in column.saturating_sub(1)..(column + 2).min(columns) {
                    if let Some((area, count)) = cells[row * columns + column].take() {
                        place = (join(place.0, area), place.1 + count);
                        left.push(row * columns + column);
                    }
                }
            }
        }
        places.push(place);
    }
    places.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    places
}

fn join(a: Rect, b: Rect) -> Rect {
    let area = area(a).union(area(b));
    Rect::new(
        area.x as i32,
        area.y as i32,
        area.width as u32,
        area.height as u32,
    )
}

fn area(rect: Rect) -> Area {
    Area::new(
        rect.x.into(),
        rect.y.into(),
        rect.width.into(),
        rect.height.into(),
    )
}

/// Which pixels differ in a way that counts. Both frames have the same size.
fn marks(kept: &Frame, now: &Frame) -> Vec<bool> {
    let [width, height] = now.size().map(|side| side as usize);
    let (old, new) = (
        kept.bgra().as_chunks::<4>().0,
        now.bgra().as_chunks::<4>().0,
    );
    let differs = |at: usize| {
        let pair = old[at].iter().zip(&new[at]);
        pair.take(3).any(|(a, b)| a.abs_diff(*b) > LEVELS)
    };
    let mut marks = vec![false; width * height];
    // For each cell, by colour: what the pixels that were let pass gained and
    // lost. Smoothing moves the ink of a letter, but keeps the amount.
    let cell = CELL as usize;
    let columns = width.div_ceil(cell);
    let mut passed = vec![([0i64; 3], [0i64; 3]); columns * height.div_ceil(cell)];
    for y in 0..height {
        let row = y * width..(y + 1) * width;
        if old[row.clone()] == new[row.clone()] {
            continue;
        }
        for x in 0..width {
            let at = y * width + x;
            // The place next to a difference counts too: a thin line that
            // moved by a pixel shows there.
            let near = (x.saturating_sub(1)..(x + 2).min(width)).any(|x| differs(y * width + x));
            if !near {
                continue;
            }
            if blurred_differs(old, new, [width, height], x, y) {
                marks[at] = differs(at);
                if !marks[at] {
                    // Marked where it can be seen.
                    for x in [x.wrapping_sub(1), x + 1] {
                        if x < width && differs(y * width + x) {
                            marks[y * width + x] = true;
                        }
                    }
                }
            }
            if differs(at) {
                let (sum, all) = &mut passed[y / cell * columns + x / cell];
                for part in 0..3 {
                    let change = i64::from(new[at][part]) - i64::from(old[at][part]);
                    sum[part] += change;
                    all[part] += change.abs();
                }
            }
        }
    }
    // More ink or less, all in one direction: another colour, or bolder.
    for y in 0..height {
        for x in 0..width {
            let (sum, all) = passed[y / cell * columns + x / cell];
            let one_way =
                (0..3).any(|part| all[part] > 150 && sum[part].abs() * 10 > all[part] * 8);
            if one_way && differs(y * width + x) {
                marks[y * width + x] = true;
            }
        }
    }
    marks
}

/// Whether the average of three pixels in a row differs by more than the way
/// a letter is smoothed can explain.
fn blurred_differs(old: &[[u8; 4]], new: &[[u8; 4]], size: [usize; 2], x: usize, y: usize) -> bool {
    let [width, height] = size;
    let across = x.saturating_sub(1)..(x + 2).min(width);
    let wide = x.saturating_sub(2)..(x + 3).min(width);
    let down = y.saturating_sub(1)..(y + 2).min(height);
    (0..3).any(|part| {
        let sum = |frame: &[[u8; 4]]| -> i32 {
            across
                .clone()
                .map(|x| i32::from(frame[y * width + x][part]))
                .sum()
        };
        let apart = (sum(old) - sum(new)).abs();
        if apart <= 3 * i32::from(LEVELS) {
            return false;
        }
        let range = |frame: &[[u8; 4]]| {
            let (mut least, mut most) = (255, 0);
            for y in down.clone() {
                for pixel in &frame[y * width + wide.start..y * width + wide.end] {
                    least = least.min(pixel[part]);
                    most = most.max(pixel[part]);
                }
            }
            i32::from(most) - i32::from(least)
        };
        // A moved line gives a third of the contrast.
        apart * 100 > 3 * 26 * range(old).max(range(new))
    })
}

fn holds_text(control: &Control) -> bool {
    ["edit", "textbox", "document", "combobox"].contains(&control.role.as_str())
        || control.state["focused"] == true
}

/// A text cursor that is shown or not is all that differs in `changed`, the
/// area that holds every pixel that does. If the app does not say where the
/// focus is, the shape alone decides.
pub fn is_cursor(before: &Frame, after: &Frame, changed: Rect, controls: &[Control]) -> bool {
    if before.size() != after.size() || changed.width > 3 || !(8..=80).contains(&changed.height) {
        return false;
    }
    let width = after.size()[0] as usize;
    let (old, new) = (
        before.bgra().as_chunks::<4>().0,
        after.bgra().as_chunks::<4>().0,
    );
    let bar = area(changed);
    let full = (bar.y..bar.y + bar.height)
        .flat_map(|y| (bar.x..bar.x + bar.width).map(move |x| y as usize * width + x as usize))
        .all(|at| old[at] != new[at]);
    let mut fields = controls.iter().filter(|control| holds_text(control));
    let known = controls
        .iter()
        .any(|control| control.state["focused"] == true);
    full && (!known || fields.any(|field| area(field.bounds).intersect(bar) == bar))
}

/// A text cursor: one narrow upright bar in a text box, and nothing else there.
fn forgive_cursor(kept: &Frame, now: &Frame, controls: &[Control], marks: &mut [bool]) {
    let [width, height] = now.size();
    let whole = area(Rect::new(0, 0, width, height));
    let (old, new) = (
        kept.bgra().as_chunks::<4>().0,
        now.bgra().as_chunks::<4>().0,
    );
    for control in controls {
        if !holds_text(control) {
            continue;
        }
        let box_ = area(control.bounds).intersect(whole);
        let mut bar: Option<Rect> = None;
        let mut count = 0;
        for y in box_.y..box_.y + box_.height {
            for x in box_.x..box_.x + box_.width {
                let at = (y * i64::from(width) + x) as usize;
                if old[at] != new[at] {
                    let here = Rect::new(x as i32, y as i32, 1, 1);
                    bar = Some(bar.map_or(here, |bar| join(bar, here)));
                    count += 1;
                }
            }
        }
        let Some(bar) = bar else { continue };
        if bar.width <= 3 && (8..=80).contains(&bar.height) && count == bar.width * bar.height {
            for y in bar.y as u32..bar.y as u32 + bar.height {
                for x in bar.x as u32..bar.x as u32 + bar.width {
                    marks[(y * width + x) as usize] = false;
                }
            }
            return;
        }
    }
}

/// Dark or light, by what most of the window shows.
pub fn is_dark(frame: &Frame) -> bool {
    let mut light = frame
        .bgra()
        .as_chunks::<4>()
        .0
        .iter()
        .step_by(37)
        .map(|&[b, g, r, _]| (u32::from(r) * 54 + u32::from(g) * 183 + u32::from(b) * 19) / 256)
        .collect::<Vec<_>>();
    light.sort_unstable();
    light.get(light.len() / 2).is_some_and(|light| *light < 110)
}

/// Whether text in it is smoothed with ClearType: single pixels with a colour
/// that those left and right of them take back.
fn has_coloured_edges(frame: &Frame) -> bool {
    let width = frame.size()[0] as usize;
    let chroma =
        |color: [i32; 3]| color.iter().max().unwrap_or(&0) - color.iter().min().unwrap_or(&0);
    let pixels = frame.bgra().as_chunks::<4>().0;
    let edges = pixels.chunks_exact(width).flat_map(|row| row.windows(3));
    let edges = edges.filter(|three| {
        let of = |pixel: [u8; 4]| [pixel[0], pixel[1], pixel[2]].map(i32::from);
        let sum = [0, 1, 2].map(|part| three.iter().map(|pixel| of(*pixel)[part]).sum::<i32>());
        chroma(of(three[1])) > 40 && chroma(sum) < 60
    });
    edges.take(30).count() == 30
}

/// Fails with one line that says what is different and where.
///
/// `outer` is the size of the window with its frame, which a picture may lack.
pub fn judge(
    kept: &Frame,
    now: &Frame,
    controls: &[Control],
    outer: Option<[u32; 2]>,
) -> std::result::Result<(), String> {
    let ([width, height], size) = (kept.size(), now.size());
    let mut other = Vec::new();
    if kept.dpi().map(f32::round) != now.dpi().map(f32::round) {
        let percent = |frame: &Frame| (frame.dpi()[0] / 0.96).round();
        other.push(format!(
            "it was kept at a scale of {}%, and now it is {}%",
            percent(kept),
            percent(now)
        ));
    }
    if [width, height] != size {
        let mut advice = String::new();
        if let Some(outer) = outer.filter(|_| other.is_empty()) {
            let side = |at: usize| (outer[at] + kept.size()[at]).saturating_sub(size[at]);
            advice = format!(". To compare: winstage do resize:{}x{}", side(0), side(1));
        }
        other.push(format!(
            "it was kept at {width}x{height}, and is {}x{} now{advice}",
            size[0], size[1]
        ));
    }
    if other.is_empty() {
        let places = places(kept, now, controls);
        if places.is_empty() {
            return Ok(());
        }
        let dark = |frame| if is_dark(frame) { "dark" } else { "light" };
        if dark(kept) != dark(now) {
            other.push(format!(
                "it was kept {}, and the window is {} now",
                dark(kept),
                dark(now)
            ));
        } else if let (kept @ true, now @ false) | (kept @ false, now @ true) =
            (has_coloured_edges(kept), has_coloured_edges(now))
        {
            let word = |coloured| if coloured { "coloured" } else { "grey" };
            other.push(format!(
                "its text was smoothed with {} edges, and now with {} ones, which changes the letters. If the app looks right: winstage keep",
                word(kept),
                word(now)
            ));
        } else {
            return Err(differences(&places, controls));
        }
    }
    Err(other.join(", and "))
}

fn differences(places: &[(Rect, usize)], controls: &[Control]) -> String {
    const MOST: usize = 3;
    let told: Vec<_> = places
        .iter()
        .take(MOST)
        .map(|(place, _)| {
            let Rect {
                x,
                y,
                width,
                height,
            } = *place;
            let at = match owner(*place, controls) {
                Some(id) => format!(" at {id}"),
                None => String::new(),
            };
            format!("{x},{y} {width}x{height}{at}")
        })
        .collect();
    let more = match places.len().saturating_sub(MOST) {
        0 => String::new(),
        more => format!(", and {more} more"),
    };
    let count = match places.len() {
        1 => "1 place differs".into(),
        count => format!("{count} places differ"),
    };
    format!("{count}: {}{more}", told.join(", "))
}

/// The smallest control that most of the place is in.
fn owner(place: Rect, controls: &[Control]) -> Option<&str> {
    let size = |rect: Rect| u64::from(rect.width) * u64::from(rect.height);
    let within = controls.iter().filter(|control| {
        let shared = area(control.bounds).intersect(area(place));
        control.state["window"].is_null() && (shared.width * shared.height) as u64 * 2 > size(place)
    });
    within
        .min_by_key(|control| size(control.bounds))
        .map(|control| control.id.as_str())
}

/// Kept, now, and what differs, side by side.
pub fn picture(kept: &Frame, now: &Frame, name: &str, folder: &Path) -> Result<PathBuf> {
    let at = Placement {
        window: 0,
        x: 0,
        y: 0,
        visible: true,
    };
    let whole = |frame: &Frame| Area::of(frame.size(), at);
    let same_size = kept.size() == now.size();
    let mut part = whole(now);
    if same_size {
        let all = places(kept, now, &[]).into_iter().map(|(place, _)| place);
        if let Some(all) = all.reduce(join) {
            part = area(all).with_context(part);
        }
    }
    let panel = |title: &str, image: Image| Panel {
        title: title.into(),
        detail: String::new(),
        image,
        mark: None,
    };
    let old = Image::cut(kept, at, if same_size { part } else { whole(kept) });
    let new = Image::cut(now, at, part);
    let mut panels = Vec::new();
    if same_size {
        let all = Area::new(0, 0, part.width, part.height);
        let difference = Image::difference([&old, &new, &old], all, LEVELS);
        panels.push(panel("different", difference));
    }
    panels.insert(0, panel("now", new));
    panels.insert(0, panel("kept", old));
    let (sheet, _) = strip(&format!("same:{name}"), &panels)?;
    let path = folder.join(format!("{name}-difference.png"));
    std::fs::write(&path, sheet.png()?)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use windows::{
        Win32::Graphics::Gdi::{ANTIALIASED_QUALITY, CLEARTYPE_QUALITY, FONT_QUALITY},
        core::w,
    };

    const SIZE: [u32; 2] = [200, 60];

    /// Dark text on light grey, as a window has it.
    fn window(text: &str, quality: FONT_QUALITY) -> Vec<u8> {
        let mask = crate::cli::image::draw_text(text, SIZE, 15, quality, w!("Segoe UI")).unwrap();
        let mut bgra = mask.bgra;
        for (index, value) in bgra.iter_mut().enumerate() {
            *value = if index % 4 == 3 {
                255
            } else {
                240 - (u32::from(*value) * 220 / 255) as u8
            };
        }
        bgra
    }

    /// The same letters with grey and with coloured edges, made from a large
    /// drawing of them as DirectWrite does it.
    fn smoothed(text: &str) -> [Vec<u8>; 2] {
        let [width, height] = SIZE;
        let large = [width * 3, height * 3];
        let mask =
            crate::cli::image::draw_text(text, large, 45, ANTIALIASED_QUALITY, w!("Segoe UI"));
        let mask = mask.unwrap().bgra;
        // The average ink of `wide` columns by three rows around a column.
        let ink = |x: i64, y: u32, wide: i64| -> i64 {
            let columns = x - wide / 2..=x + wide / 2;
            let sum: i64 = columns
                .flat_map(|x| (0..3).map(move |row| (x, y * 3 + row)))
                .filter(|(x, _)| (0..i64::from(large[0])).contains(x))
                .map(|(x, y)| i64::from(mask[((i64::from(y * large[0]) + x) * 4) as usize]))
                .sum();
            sum / (wide * 3)
        };
        [false, true].map(|coloured| {
            let mut bgra = Vec::new();
            for y in 0..height {
                for x in 0..i64::from(width) {
                    for part in 0..3 {
                        // Blue lies to the right in the pixel, red to the left.
                        let at = x * 3 + if coloured { 2 - part } else { 1 };
                        bgra.push((240 - ink(at, y, 3) * 220 / 255) as u8);
                    }
                    bgra.push(255);
                }
            }
            bgra
        })
    }

    fn frame(bgra: Vec<u8>) -> Frame {
        Frame::from_bgra(SIZE[0], SIZE[1], [96.0; 2], bgra).unwrap()
    }

    fn fill(bgra: &mut [u8], place: Rect, color: [u8; 3]) {
        for y in place.y as u32..place.y as u32 + place.height {
            for x in place.x as u32..place.x as u32 + place.width {
                let at = ((y * SIZE[0] + x) * 4) as usize;
                bgra[at..at + 3].copy_from_slice(&color);
            }
        }
    }

    fn compare(kept: &[u8], now: &[u8]) -> std::result::Result<(), String> {
        judge(&frame(kept.to_vec()), &frame(now.to_vec()), &[], None)
    }

    #[test]
    fn what_nobody_sees_passes() {
        let text = window("Save the file as", ANTIALIASED_QUALITY);
        assert_eq!(compare(&text, &text), Ok(()));
        let [grey, coloured] = smoothed("Save the file as");
        assert_ne!(grey, coloured);
        assert_eq!(compare(&grey, &coloured), Ok(()));
        assert_eq!(compare(&coloured, &grey), Ok(()));
        for other in ["Save the fi1e as", "Save the file at"] {
            for now in smoothed(other) {
                assert!(compare(&grey, &now).is_err() && compare(&coloured, &now).is_err());
            }
        }
        let mut shade = text.clone();
        shade
            .iter_mut()
            .for_each(|value| *value = value.saturating_sub(1));
        assert_eq!(compare(&text, &shade), Ok(()));
    }

    #[test]
    fn letters_of_another_shape_fail_with_the_reason() {
        let grey = window("Save the file as", ANTIALIASED_QUALITY);
        let coloured = window("Save the file as", CLEARTYPE_QUALITY);
        if grey == coloured {
            eprintln!("skipped: this PC draws both the same");
            return;
        }
        let why = compare(&grey, &coloured).unwrap_err();
        assert!(
            why.contains("with grey edges, and now with coloured ones"),
            "{why}"
        );
        // A coloured button is no text.
        let mut button = grey.clone();
        fill(&mut button, Rect::new(10, 30, 60, 20), [200, 90, 40]);
        let why = compare(&grey, &button).unwrap_err();
        assert!(why.contains("1 place differs"), "{why}");
    }

    #[test]
    fn what_a_person_sees_fails() {
        let text = window("Save the file as", ANTIALIASED_QUALITY);
        for other in [
            "Save the fi1e as",
            "Save the file at",
            "Save the file as.",
            "save the file as",
        ] {
            for quality in [ANTIALIASED_QUALITY, CLEARTYPE_QUALITY] {
                assert!(compare(&text, &window(other, quality)).is_err(), "{other}");
            }
        }
        // Everything one pixel to the right.
        let mut moved = text.clone();
        moved.copy_within(..text.len() - 4, 4);
        assert!(compare(&text, &moved).is_err());
        // And one line down.
        let stride = SIZE[0] as usize * 4;
        moved.copy_from_slice(&text);
        moved.copy_within(..text.len() - stride, stride);
        assert!(compare(&text, &moved).is_err());
        // A slightly other colour, a single dot, a thin line.
        let mut kept = text.clone();
        fill(&mut kept, Rect::new(10, 30, 60, 20), [200, 90, 40]);
        for (place, color) in [
            (Rect::new(10, 30, 60, 20), [200, 90, 48]),
            (Rect::new(150, 40, 1, 1), [0; 3]),
            (Rect::new(100, 40, 80, 1), [225; 3]),
        ] {
            let mut now = kept.clone();
            fill(&mut now, place, color);
            assert!(compare(&kept, &now).is_err(), "{place:?}");
        }
    }

    #[test]
    fn a_text_cursor_passes_only_in_a_text_box() {
        let kept = window("", ANTIALIASED_QUALITY);
        let mut now = kept.clone();
        fill(&mut now, Rect::new(40, 20, 1, 16), [0; 3]);
        let control = |role: &str| Control::new("a", role, "", Rect::new(20, 10, 100, 40));
        let ask = |now: &[u8], role| {
            judge(
                &frame(kept.clone()),
                &frame(now.to_vec()),
                &[control(role)],
                None,
            )
        };
        assert_eq!(ask(&now, "edit"), Ok(()));
        assert!(ask(&now, "button").unwrap_err().contains("40,20 1x16 at a"));
        // More than the cursor.
        fill(&mut now, Rect::new(60, 20, 1, 16), [0; 3]);
        assert!(ask(&now, "edit").is_err());
    }

    #[test]
    fn only_a_blinking_cursor_is_one() {
        let before = window("", ANTIALIASED_QUALITY);
        let field = Control::new("a", "edit", "", Rect::new(20, 10, 100, 40))
            .state(json!({ "focused": true }));
        let ask = |places: &[Rect], controls: &[Control]| {
            let mut after = before.clone();
            for place in places {
                fill(&mut after, *place, [0; 3]);
            }
            let (before, after) = (frame(before.clone()), frame(after));
            let changed = crate::session::changes::of_frames(&before, &after).unwrap();
            is_cursor(&before, &after, changed, controls)
        };
        let bar = Rect::new(40, 20, 1, 16);
        assert!(ask(&[bar], std::slice::from_ref(&field)));
        // An app that lists nothing.
        assert!(ask(&[bar], &[]));
        // Outside of the field, too wide, or with a gap as in a letter.
        assert!(!ask(
            &[Rect::new(150, 20, 1, 16)],
            std::slice::from_ref(&field)
        ));
        assert!(!ask(&[Rect::new(40, 20, 5, 16)], &[]));
        assert!(!ask(
            &[Rect::new(40, 20, 1, 3), Rect::new(40, 26, 1, 9)],
            &[]
        ));
    }

    #[test]
    fn other_sizes_scales_and_themes_are_named() {
        let light = frame(window("Save", ANTIALIASED_QUALITY));
        let small = Frame::from_bgra(100, 50, [96.0; 2], vec![240; 100 * 50 * 4]).unwrap();
        let why = judge(&small, &light, &[], Some([216, 99])).unwrap_err();
        assert!(why.contains("kept at 100x50, and is 200x60 now"), "{why}");
        // The frame around it is 16 by 39.
        assert!(why.contains("do resize:116x89"), "{why}");
        let scaled = Frame::from_bgra(SIZE[0], SIZE[1], [144.0; 2], light.bgra().to_vec()).unwrap();
        let why = judge(&scaled, &light, &[], None).unwrap_err();
        assert!(why.contains("scale of 150%, and now it is 100%"), "{why}");
        let dark: Vec<_> = light.bgra().iter().map(|value| 255 - value).collect();
        let why = judge(&light, &frame(dark), &[], None).unwrap_err();
        assert_eq!(why, "it was kept light, and the window is dark now");
    }

    #[test]
    fn the_places_that_differ_are_few_and_named() {
        let kept = window("", ANTIALIASED_QUALITY);
        let mut now = kept.clone();
        for x in [5, 80, 160] {
            fill(&mut now, Rect::new(x, 5, 20, 20), [0; 3]);
        }
        let controls = [Control::new("save", "button", "", Rect::new(78, 2, 30, 30))]
            .map(|control| control.state(json!({})));
        let why = judge(&frame(kept.clone()), &frame(now.clone()), &controls, None).unwrap_err();
        assert!(
            why.starts_with("3 places differ: ") && why.contains("80,5 20x20 at save"),
            "{why}"
        );
        let folder = std::env::temp_dir().join(format!("winstage differ {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = picture(&frame(kept), &frame(now), "a", &folder).unwrap();
        assert!(path.ends_with("a-difference.png") && path.is_file());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
