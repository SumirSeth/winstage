//! A launcher panel that slides and grows with an ease-out, as Wisp's does.
//! Its content is fixed to the panel, so on screen everything moves at once.
use std::time::Duration;
use winstage::{Blip, CheckOptions, Frame, Placement, RecordingReader, RecordingWriter, check};

/// Left, top, width and height of the real window, frame by frame.
const REAL: [[i32; 4]; 10] = [
    [570, 801, 658, 273],
    [581, 825, 665, 276],
    [591, 846, 669, 278],
    [598, 863, 673, 280],
    [605, 876, 675, 281],
    [610, 886, 677, 282],
    [614, 895, 678, 282],
    [616, 899, 679, 283],
    [618, 903, 679, 283],
    [619, 906, 680, 283],
];

const PANEL: [u8; 4] = [36, 32, 32, 255];
const ROW: [u8; 4] = [66, 58, 58, 255];
const LINE: [u8; 4] = [84, 76, 76, 255];
const TEXT: [u8; 4] = [230, 226, 226, 255];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    None,
    /// Nothing but the panel's background.
    Blank,
    /// The highlighted row is not drawn.
    MissingRow,
    /// The picture was laid out for the size of the frame before and the
    /// new strip at the bottom and right was left black.
    OneStepBehind,
}

struct Canvas {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn fill(&mut self, left: i32, top: i32, width: i32, height: i32, color: [u8; 4]) {
        for y in top.max(0)..(top + height).min(self.height) {
            for x in left.max(0)..(left + width).min(self.width) {
                let at = ((y * self.width + x) * 4) as usize;
                self.pixels[at..at + 4].copy_from_slice(&color);
            }
        }
    }

    /// Thin strokes that stand for a line of text.
    fn text(&mut self, left: i32, top: i32, words: i32) {
        for word in 0..words {
            for letter in 0..3 + (word * 7 + top) % 4 {
                let x = left + word * 46 + letter * 6;
                self.fill(x, top, 1, 11, TEXT);
                self.fill(x, top + (letter * 5 + word) % 10, 4, 1, TEXT);
            }
        }
    }
}

/// The panel at one size: a search line, rows of 50 pixels with the second
/// highlighted, and a footer under a separator that keeps its distance from
/// the bottom edge.
fn panel(width: i32, height: i32, fault: Fault, inset: i32) -> Canvas {
    let mut canvas = Canvas {
        width,
        height,
        pixels: PANEL.repeat((width * height) as usize),
    };
    if fault == Fault::Blank {
        return canvas;
    }
    canvas.text(16, 18, 5);
    for row in 0..3 {
        let top = 52 + row * 50;
        if row == 1 && fault != Fault::MissingRow {
            canvas.fill(8, top, width - 16, 50, ROW);
        }
        canvas.text(60, top + 18, 4 + row);
    }
    canvas.fill(inset, height - 37, width - 2 * inset, 1, LINE);
    canvas.text(16, height - 24, 3);
    canvas
}

fn draw(size: [i32; 2], laid_out: [i32; 2], fault: Fault, inset: i32) -> Frame {
    let mut canvas = panel(laid_out[0], laid_out[1], fault, inset);
    if laid_out != size {
        let mut grown = Canvas {
            width: size[0],
            height: size[1],
            pixels: [0, 0, 0, 255].repeat((size[0] * size[1]) as usize),
        };
        for y in 0..laid_out[1].min(size[1]) {
            let from = (y * laid_out[0] * 4) as usize;
            let to = (y * size[0] * 4) as usize;
            let len = (laid_out[0].min(size[0]) * 4) as usize;
            grown.pixels[to..to + len].copy_from_slice(&canvas.pixels[from..from + len]);
        }
        canvas = grown;
    }
    Frame::from_bgra(size[0] as u32, size[1] as u32, [96.0; 2], canvas.pixels).unwrap()
}

struct Run<'a> {
    rects: &'a [[i32; 4]],
    /// How far the separator stops short of the panel's sides.
    inset: i32,
    /// Draw the panel inside a transparent window that stays put.
    fixed: bool,
    fault: Fault,
    /// The frame with the fault.
    at: usize,
}

/// Frames before the animation starts and after it ends.
const HOLD: usize = 4;
const STAGE: [i32; 4] = [-300, 250, 1900, 1150];

/// Hold, animate through `rects`, hold.
fn blips(run: &Run, options: &CheckOptions) -> Vec<Blip> {
    let name = format!(
        "winstage-launcher-{}-{:?}.wsr",
        std::process::id(),
        std::thread::current().id()
    );
    let path = std::env::temp_dir().join(name);
    let mut writer = RecordingWriter::create(&path, u64::MAX).unwrap();
    let hold = |rect: &[i32; 4]| std::iter::repeat_n(*rect, HOLD);
    let all: Vec<_> = hold(&run.rects[0])
        .chain(run.rects.iter().copied())
        .chain(hold(&run.rects[run.rects.len() - 1]))
        .collect();
    for (i, &[left, top, width, height]) in all.iter().enumerate() {
        let fault = if i == run.at { run.fault } else { Fault::None };
        let laid_out = if fault == Fault::OneStepBehind {
            [all[i - 1][2], all[i - 1][3]]
        } else {
            [width, height]
        };
        let mut frame = draw([width, height], laid_out, fault, run.inset);
        let mut placement = Placement {
            window: 0x51a,
            x: left,
            y: top,
            visible: true,
        };
        if run.fixed {
            let [x, y, stage_width, stage_height] = STAGE;
            let mut stage = vec![0; (stage_width * stage_height * 4) as usize];
            for row in 0..height {
                let from = (row * width * 4) as usize;
                let to = (((top - y + row) * stage_width + left - x) * 4) as usize;
                let len = (width * 4) as usize;
                stage[to..to + len].copy_from_slice(&frame.bgra()[from..from + len]);
            }
            frame = Frame::from_bgra(stage_width as u32, stage_height as u32, [96.0; 2], stage)
                .unwrap();
            placement = Placement { x, y, ..placement };
        }
        writer.drain();
        let time = Duration::from_micros(6944 * i as u64);
        assert_eq!(writer.push(time, placement, None, frame).unwrap(), Some(i));
    }
    writer.finish().unwrap();
    let mut reader = RecordingReader::open(&path).unwrap();
    let found = check(&mut reader, options);
    drop(reader);
    std::fs::remove_file(path).unwrap();
    found.unwrap().blips
}

/// The same path at another speed, or mirrored.
fn vary(scale: f32, flip_x: bool, flip_y: bool) -> Vec<[i32; 4]> {
    let [left0, top0, ..] = REAL[0];
    REAL.iter()
        .map(|&[left, top, width, height]| {
            let dx = ((left - left0) as f32 * scale).round() as i32;
            let dy = ((top - top0) as f32 * scale).round() as i32;
            [
                if flip_x {
                    left0 - dx - width
                } else {
                    left0 + dx
                },
                if flip_y {
                    top0 - dy - height
                } else {
                    top0 + dy
                },
                width,
                height,
            ]
        })
        .collect()
}

fn run(rects: &[[i32; 4]], inset: i32) -> Run<'_> {
    Run {
        rects,
        inset,
        fixed: false,
        fault: Fault::None,
        at: 0,
    }
}

/// Separator insets at which the check reported the separator as a blip of
/// 600 to 630 pixels, in up to two frames of the real slide, before it knew
/// that what is fixed to a window moves with it and may grow on the way.
const INSETS: [i32; 3] = [11, 16, 20];

#[test]
fn the_real_slide_is_silent() {
    // Without optimisation, one of them.
    for inset in &INSETS[if cfg!(debug_assertions) { 1..2 } else { 0..3 }] {
        let inset = *inset;
        let hits = blips(&run(&REAL, inset), &CheckOptions::default());
        assert_eq!(hits, [], "inset {inset}");
    }
}

#[test]
#[cfg_attr(debug_assertions, ignore = "about 30 s without optimisation")]
fn other_speeds_and_directions_are_silent() {
    let paths = [
        (1.0, false, false),
        (1.0, true, false),
        (1.0, false, true),
        (1.0, true, true),
        (0.25, false, false),
        (0.5, true, false),
        (1.5, false, true),
        (2.0, false, false),
    ];
    for (scale, flip_x, flip_y) in paths {
        let rects = vary(scale, flip_x, flip_y);
        for inset in [0, 11, 16, 20, 24, 27] {
            // Inside a window that stays put, the check has only the pixels
            // to tell it that the panel moves.
            for fixed in [false, true] {
                let run = Run {
                    fixed,
                    ..run(&rects, inset)
                };
                let hits = blips(&run, &CheckOptions::default());
                let case = format!("speed {scale}, flipped {flip_x} {flip_y}, inset {inset}");
                assert_eq!(hits, [], "{case}, fixed {fixed}");
            }
        }
    }
}

/// The highlighted row in animation frame `step`, on screen.
fn row(rects: &[[i32; 4]], step: usize) -> winstage::Rect {
    let [left, top, width, _] = rects[step];
    winstage::Rect::new(left + 8, top + 102, width as u32 - 16, 50)
}

/// The hit covers the part of the row that was there before and after.
fn is_the_row(hit: &Blip, step: usize) {
    let (bounds, whole) = (hit.bounds, row(&REAL, step));
    assert_eq!((bounds.x, bounds.y, bounds.height), (whole.x, whole.y, 50));
    assert!(bounds.width <= whole.width && bounds.width + 16 > whole.width);
    assert!(hit.frames == 1 && hit.pixels > 30_000);
}

fn faults(steps: &[usize]) {
    for &step in steps {
        let at = HOLD + step;
        let faulty = |fault| Run {
            fault,
            at,
            ..run(&REAL, 16)
        };
        // A blank frame: the row is the largest thing that went missing.
        // The separator can show as a blip of its own, in that frame or up
        // to two frames away, because its way in or out is cut off.
        let hits = blips(&faulty(Fault::Blank), &CheckOptions::default());
        let large = |hit: &&Blip| hit.index == at && hit.pixels > 1000;
        let found: Vec<_> = hits.iter().filter(large).collect();
        assert_eq!(found.len(), 1, "blank at {step}: {hits:?}");
        is_the_row(found[0], step);
        assert!(hits.iter().all(|hit| hit.index.abs_diff(at) <= 2));

        let hits = blips(&faulty(Fault::MissingRow), &CheckOptions::default());
        assert_eq!(hits.len(), 1, "missing row at {step}: {hits:?}");
        assert_eq!(hits[0].index, at);
        is_the_row(&hits[0], step);

        // A picture laid out for the size of the frame before, with a black
        // strip where the window grew, is not found. Fixed to the top left
        // it sits where a late picture would, and the strip covers pixels
        // the window did not have the frame before: nobody knows what they
        // showed, so they cannot be said to have come back.
        let hits = blips(&faulty(Fault::OneStepBehind), &CheckOptions::default());
        assert_eq!(hits, [], "one step behind at {step}");
    }
}

#[test]
fn a_blank_frame_and_a_missing_row_are_found_at_full_speed() {
    faults(&[1]);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "about 30 s without optimisation")]
fn faults_are_found_in_every_frame_of_the_slide() {
    faults(&(0..REAL.len()).collect::<Vec<_>>());
}

/// When the panel slides inside a window that stays put, everything changes
/// on screen in every frame and the check has no window to follow. It then
/// finds these faults only where the panel moves a few pixels a frame.
#[test]
#[cfg_attr(debug_assertions, ignore = "about 20 s without optimisation")]
fn inside_a_fixed_window_faults_are_found_once_the_slide_slows() {
    for fault in [Fault::Blank, Fault::MissingRow] {
        for step in 7..REAL.len() {
            let run = Run {
                fixed: true,
                fault,
                at: HOLD + step,
                ..run(&REAL, 16)
            };
            let hits = blips(&run, &CheckOptions::default());
            let found = hits
                .iter()
                .any(|hit| hit.index == HOLD + step && hit.pixels > 20_000);
            assert!(found, "{fault:?} at {step}: {hits:?}");
        }
    }
}

#[test]
fn a_window_out_of_place_for_one_frame_is_found() {
    let mut rects = [REAL[9]; 6];
    rects[3][0] += 40;
    rects[3][1] -= 6;
    let hits = blips(&run(&rects, 16), &CheckOptions::default());
    assert!(!hits.is_empty());
    assert!(
        hits.iter()
            .all(|hit| hit.index == HOLD + 3 && hit.frames == 1),
        "{hits:?}"
    );
    assert!(
        hits.iter().map(|hit| hit.pixels).sum::<usize>() > 10_000,
        "{hits:?}"
    );
}

/// A dock that turns into the launcher, as Wisp's does: the window grows
/// from its bottom middle while the dock's row of icons grows a little with
/// it and fades out. Nothing is fixed to the window and nothing keeps its
/// colour, so only the window's own change says where the row came from.
mod morph {
    use super::*;

    const DOCK: [i32; 2] = [409, 56];
    const OPEN: [i32; 2] = [680, 283];
    /// How far the window has got, frame by frame.
    const TRAVEL: [f32; 9] = [0.0, 0.22, 0.42, 0.58, 0.71, 0.82, 0.91, 0.97, 1.0];
    /// How much of the row shows in each of those frames.
    const SHOWS: [f32; 9] = [1.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    const ICON: [u8; 4] = [70, 130, 220, 255];
    const MARK: [u8; 4] = [240, 236, 230, 255];

    #[derive(Clone, Copy, PartialEq)]
    pub enum Fault {
        None,
        /// The row is drawn at full strength, 30 pixels to the right.
        RowAside,
        /// A black bar over the middle of the row.
        Bar,
    }

    fn mix(over: [u8; 4], shows: f32) -> [u8; 4] {
        let channel =
            |i: usize| (PANEL[i] as f32 + (over[i] as f32 - PANEL[i] as f32) * shows).round() as u8;
        [channel(0), channel(1), channel(2), 255]
    }

    fn size(step: usize) -> [i32; 2] {
        let at = |i: usize| DOCK[i] + ((OPEN[i] - DOCK[i]) as f32 * TRAVEL[step]).round() as i32;
        [at(0), at(1)]
    }

    fn frame(step: usize, fault: Fault) -> (Frame, [i32; 2]) {
        let [width, height] = size(step);
        let mut canvas = Canvas {
            width,
            height,
            pixels: PANEL.repeat((width * height) as usize),
        };
        let scale = (width as f32 / DOCK[0] as f32).min(1.15);
        let (shows, aside) = match fault {
            Fault::RowAside => (1.0, 30.0),
            _ => (SHOWS[step], 0.0),
        };
        // Seven icons of 40 pixels, 52 apart, about the bottom middle.
        let place = |x: f32, y: f32| {
            let left = width as f32 / 2.0 + aside + (x - 182.0) * scale;
            let top = height as f32 - (56.0 - y) * scale;
            (left.round() as i32, top.round() as i32)
        };
        for icon in 0..7 {
            let x = icon as f32 * 52.0 + 6.0;
            let (left, top) = place(x, 8.0);
            let (right, bottom) = place(x + 40.0, 48.0);
            // No two icons alike, and none the same all over.
            let tint = |part: i32| {
                let [blue, green, red, _] = ICON;
                let turn = (icon * 29 + part * 17) as u8;
                [
                    blue.wrapping_sub(turn),
                    green.wrapping_add(turn / 2),
                    red.wrapping_add(turn.wrapping_mul(3)),
                    255,
                ]
            };
            for part in 0..4 {
                let (from, to) = (
                    left + (right - left) * part / 4,
                    left + (right - left) * (part + 1) / 4,
                );
                canvas.fill(from, top, to - from, bottom - top, mix(tint(part), shows));
            }
            let (left, top) = place(x + 10.0 + icon as f32, 18.0);
            let (right, bottom) = place(x + 24.0 + icon as f32, 26.0 + icon as f32);
            canvas.fill(left, top, right - left, bottom - top, mix(MARK, shows));
        }
        if fault == Fault::Bar {
            canvas.fill(width / 2 - 20, height - 50, 40, 44, [0, 0, 0, 255]);
        }
        let frame = Frame::from_bgra(width as u32, height as u32, [96.0; 2], canvas.pixels);
        (frame.unwrap(), [960 - width / 2, 1060 - height])
    }

    /// Hold the dock, open, hold the launcher. `at` counts the open's frames.
    pub fn blips(fault: Fault, at: usize) -> Vec<Blip> {
        let name = format!(
            "winstage-morph-{}-{:?}.wsr",
            std::process::id(),
            std::thread::current().id()
        );
        let path = std::env::temp_dir().join(name);
        let mut writer = RecordingWriter::create(&path, u64::MAX).unwrap();
        let steps = std::iter::repeat_n(0, HOLD)
            .chain(0..TRAVEL.len())
            .chain(std::iter::repeat_n(TRAVEL.len() - 1, HOLD));
        for (i, step) in steps.enumerate() {
            let fault = if i == HOLD + at { fault } else { Fault::None };
            let (frame, [x, y]) = frame(step, fault);
            let placement = Placement {
                window: 0x51a,
                x,
                y,
                visible: true,
            };
            writer.drain();
            let time = Duration::from_micros(6944 * i as u64);
            assert_eq!(writer.push(time, placement, None, frame).unwrap(), Some(i));
        }
        writer.finish().unwrap();
        let mut reader = RecordingReader::open(&path).unwrap();
        let found = check(&mut reader, &CheckOptions::default());
        drop(reader);
        std::fs::remove_file(path).unwrap();
        found.unwrap().blips
    }
}

/// Before the check followed a picture that grows and fades with its window,
/// it reported the icons in the one frame that shows them larger and half
/// faded: they cover pixels beside them and are gone a frame later.
#[test]
fn a_row_that_grows_and_fades_with_its_window_is_silent() {
    assert_eq!(morph::blips(morph::Fault::None, 0), []);
}

#[test]
fn faults_in_a_row_that_grows_and_fades_are_found() {
    use morph::Fault;
    // The frame in which the row still shows, half faded.
    for at in [1] {
        for (fault, name) in [(Fault::RowAside, "row aside"), (Fault::Bar, "bar")] {
            let hits = morph::blips(fault, at);
            let found = hits
                .iter()
                .any(|hit| hit.index == HOLD + at && hit.pixels > 1000);
            assert!(found, "{name} at {at}: {hits:?}");
        }
    }
    // With the window at rest the same faults are found too.
    for (fault, name) in [(Fault::RowAside, "row aside"), (Fault::Bar, "bar")] {
        let hits = morph::blips(fault, 0);
        assert!(
            hits.iter()
                .any(|hit| hit.index == HOLD && hit.pixels > 1000),
            "{name} at rest: {hits:?}"
        );
    }
}
