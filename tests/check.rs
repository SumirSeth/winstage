//! What `check` makes of time, hidden frames, gaps, several windows, and a
//! window that grows and then changes its colours.
#[path = "support/recorded.rs"]
mod recorded;

use recorded::Temp;
use std::time::Duration;
use winstage::{
    Blip, CheckOptions, Frame, Placement, RecordingReader, RecordingWriter, Rect, Report, check,
};

struct Shot {
    ms: u64,
    window: u64,
    /// Left, top, width, height on screen.
    rect: [i32; 4],
    visible: bool,
    pixels: Vec<u8>,
}

fn shot(ms: u64, rect: [i32; 4], pixels: Vec<u8>) -> Shot {
    Shot {
        ms,
        window: 1,
        rect,
        visible: true,
        pixels,
    }
}

fn report(name: &str, shots: Vec<Shot>, options: &CheckOptions) -> Report {
    let temp = Temp::new(name);
    let mut writer = RecordingWriter::create(&temp.0, u64::MAX).unwrap();
    for (i, shot) in shots.into_iter().enumerate() {
        let [x, y, width, height] = shot.rect;
        let placement = Placement {
            window: shot.window,
            x,
            y,
            visible: shot.visible,
        };
        let frame = Frame::from_bgra(width as u32, height as u32, [96.0; 2], shot.pixels).unwrap();
        writer.drain();
        let time = Duration::from_millis(shot.ms);
        assert_eq!(writer.push(time, placement, None, frame).unwrap(), Some(i));
    }
    writer.finish().unwrap();
    check(&mut RecordingReader::open(&temp.0).unwrap(), options).unwrap()
}

fn blips(name: &str, shots: Vec<Shot>, options: &CheckOptions) -> Vec<Blip> {
    report(name, shots, options).blips
}

const SIDE: i32 = 60;
const HERE: [i32; 4] = [-20, 30, SIDE, SIDE];

fn fill(pixels: &mut [u8], width: i32, [left, top, w, h]: [i32; 4], color: [u8; 4]) {
    for y in top..top + h {
        for x in left..left + w {
            let at = ((y * width + x) * 4) as usize;
            pixels[at..at + 4].copy_from_slice(&color);
        }
    }
}

/// A grey square, with a lit 30 by 20 control when `lit`.
fn square(lit: bool) -> Vec<u8> {
    let mut pixels = [90, 90, 90, 255].repeat((SIDE * SIDE) as usize);
    if lit {
        fill(&mut pixels, SIDE, [10, 20, 30, 20], [250, 180, 60, 255]);
    }
    pixels
}

const LIT: Rect = Rect::new(-10, 50, 30, 20);

fn options() -> CheckOptions {
    let mut options = CheckOptions::default();
    options.min_pixels = 100;
    options
}

#[test]
fn a_blip_is_short_in_frames_and_in_time() {
    // An app that draws only on change: a control lit for one frame.
    let lit_for = |ms: u64| {
        let times = [0, 500, 500 + ms, 900 + ms];
        let shots = times
            .iter()
            .enumerate()
            .map(|(i, &at)| shot(at, HERE, square(i == 1)))
            .collect();
        move |options: &CheckOptions| blips("time", shots, options)
    };
    let hits = lit_for(16)(&options());
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].window, 1);
    assert_eq!((hits[0].index, hits[0].frames), (1, 1));
    assert_eq!(hits[0].time, Duration::from_millis(500));
    assert_eq!((hits[0].bounds, hits[0].pixels), (LIT, 600));
    assert_eq!(lit_for(50)(&options()).len(), 1);
    // It stood for 100 ms: someone hovered it.
    assert_eq!(lit_for(100)(&options()), []);
    assert_eq!(lit_for(51)(&options()), []);
    let mut patient = options();
    patient.max_time = Duration::from_millis(100);
    assert_eq!(lit_for(100)(&patient).len(), 1);
    // Two frames in 40 ms are a blip, in 60 ms they are not.
    let two = |step: u64| {
        let shots = (0..5)
            .map(|i| shot(i * step, HERE, square(i == 2 || i == 3)))
            .collect();
        blips("two", shots, &options())
    };
    assert_eq!(two(20).len(), 1);
    assert_eq!(two(20)[0].frames, 2);
    assert_eq!(two(30), []);
}

#[test]
fn a_frame_nobody_saw_is_no_blip_and_ends_the_sequence() {
    let run = |hide: Option<usize>, lit: usize| {
        let shots = (0..6)
            .map(|i| Shot {
                visible: hide != Some(i),
                ..shot(i as u64 * 16, HERE, square(i == lit))
            })
            .collect();
        blips("hidden", shots, &options())
    };
    assert_eq!(run(None, 2).len(), 1);
    // Drawn while hidden.
    assert_eq!(run(Some(2), 2), []);
    // The frame before or after it was hidden: nothing to compare with.
    assert_eq!(run(Some(1), 2), []);
    assert_eq!(run(Some(3), 2), []);
    assert_eq!(run(Some(0), 2).len(), 1);
    assert_eq!(run(Some(4), 2).len(), 1);
}

#[test]
fn windows_are_checked_apart() {
    // Window 2 draws between the frames of window 1 and sits on top of it.
    let mut shots = Vec::new();
    for i in 0..5 {
        shots.push(shot(i * 16, HERE, square(i == 2)));
        shots.push(Shot {
            window: 2,
            ..shot(i * 16 + 3, HERE, square(i % 2 == 0))
        });
    }
    let hits = blips("windows", shots, &options());
    let found: Vec<_> = hits.iter().map(|hit| (hit.window, hit.index)).collect();
    assert_eq!(found, [(2, 3), (1, 4), (2, 5), (2, 7)]);
}

#[test]
fn ignored_areas_are_on_screen() {
    let shots = || (0..4).map(|i| shot(i * 16, HERE, square(i == 1))).collect();
    let ignoring = |area| {
        let mut options = options();
        options.ignore = vec![area];
        options
    };
    let over = [LIT.x, LIT.y, 30, 20];
    assert_eq!(blips("ignore", shots(), &ignoring(over)), []);
    // The same numbers in the window's own coordinates miss it.
    assert_eq!(
        blips("ignore", shots(), &ignoring([10, 20, 30, 20])).len(),
        1
    );
    let bad = ignoring([0, 0, -1, 5]);
    let temp = Temp::new("bad");
    let writer = RecordingWriter::create(&temp.0, 1 << 20).unwrap();
    writer.finish().unwrap();
    assert!(check(&mut RecordingReader::open(&temp.0).unwrap(), &bad).is_err());
}

/// No blips says nothing unless something was judged.
#[test]
fn a_report_says_how_much_was_compared() {
    let counts = |times: &[u64], hidden: usize| {
        let shots = times
            .iter()
            .enumerate()
            .map(|(i, &ms)| Shot {
                visible: i != hidden,
                ..shot(ms, HERE, square(i == 2))
            })
            .collect();
        let report = report("counts", shots, &options());
        let blips = report.blips.len();
        (blips, report.pairs, report.judged, report.slow, report.gaps)
    };
    let none = usize::MAX;
    assert_eq!(counts(&[0, 16, 32, 48, 64], none), (1, 4, 3, 0, 0));
    // The same flash in an app that draws ten times a second goes by.
    assert_eq!(counts(&[0, 100, 200, 300, 400], none), (0, 4, 0, 3, 0));
    assert_eq!(counts(&[0, 100, 200, 220, 400], none), (1, 4, 1, 2, 0));
    // Hidden in the middle: two pairs, and no frame between two others.
    assert_eq!(counts(&[0, 16, 32, 48, 64], 2), (0, 2, 0, 0, 0));
    assert_eq!(counts(&[0, 16], none), (0, 1, 0, 0, 0));
}

#[derive(Clone, Copy, PartialEq)]
enum Theme {
    Light,
    Dark,
    /// The light panel with its second row left out.
    LightWithoutRow,
}

/// A panel like examples/panel: a title, a button fixed to the right edge,
/// three rows as wide as the window, and a hint fixed to the bottom edge.
fn panel([_, _, width, height]: [i32; 4], theme: Theme) -> Vec<u8> {
    let [bg, card, ink] = if theme == Theme::Dark {
        [[38, 36, 28, 255], [54, 52, 40, 255], [230, 240, 236, 255]]
    } else {
        [
            [243, 246, 241, 255],
            [255, 255, 255, 255],
            [43, 43, 28, 255],
        ]
    };
    let mut pixels = bg.repeat((width * height) as usize);
    fill(&mut pixels, width, [22, 26, 150, 18], ink);
    fill(&mut pixels, width, [width - 82, 24, 60, 32], card);
    for row in 0..3 {
        if row == 1 && theme == Theme::LightWithoutRow {
            continue;
        }
        let top = 76 + row * 54;
        fill(&mut pixels, width, [22, top, width - 44, 48], card);
        fill(&mut pixels, width, [34, top + 18, 60 + row * 12, 3], ink);
        fill(&mut pixels, width, [34, top + 26, 40, 3], ink);
    }
    fill(&mut pixels, width, [22, height - 30, 120, 3], ink);
    pixels
}

/// The panel opens: it moves up and grows, in a build so slow that it gets
/// there in three steps.
const OPENING: [[i32; 4]; 4] = [
    [150, 156, 392, 280],
    [150, 135, 420, 342],
    [150, 124, 434, 375],
    [150, 120, 440, 388],
];

fn opening(themes: [Theme; 6]) -> Vec<Blip> {
    opening_in([0, 0, 1, 2, 3, 3], themes)
}

fn opening_in(steps: [usize; 6], themes: [Theme; 6]) -> Vec<Blip> {
    let rects = steps.map(|step| OPENING[step]);
    let shots = (0..6)
        .map(|i| shot(i as u64 * 16, rects[i], panel(rects[i], themes[i])))
        .collect();
    blips("opening", shots, &CheckOptions::default())
}

/// A hit of 128,355 pixels in examples/panel came from this: one frame
/// shows the old colours in a new place and size, and the next the new
/// colours. Nothing comes back, so nothing is a blip. Before, on screen the
/// shifted rows left the line from old to new colour, and the strip the
/// window had just grown into counted as if it had shown something before.
/// The build was slow enough to open in one step, which this repeats.
#[test]
fn growing_and_then_changing_colours_is_no_blip() {
    use Theme::{Dark, Light};
    // Without optimisation, only the case that gave the hit.
    let quick = cfg!(debug_assertions);
    for steps in [[0, 0, 3, 3, 3, 3], [0, 0, 1, 3, 3, 3], [0, 0, 1, 2, 3, 3]] {
        for change_at in if quick { 3..4 } else { 1..6 } {
            let themes = std::array::from_fn(|i| if i < change_at { Light } else { Dark });
            let hits = opening_in(steps, themes);
            assert_eq!(hits, [], "{steps:?}, new colours from frame {change_at}");
        }
    }
    assert_eq!(opening([Dark, Light, Light, Light, Light, Light]), []);
    // Dark for one frame is a blip, growing or not.
    let hits = opening([Light, Light, Dark, Light, Light, Light]);
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|hit| hit.index == 2 && hit.frames == 1));
    assert!(hits.iter().map(|hit| hit.pixels).sum::<usize>() > 100_000);
}

#[test]
fn a_row_missing_for_one_frame_while_growing_is_found() {
    use Theme::{Light, LightWithoutRow};
    for at in if cfg!(debug_assertions) { 2..3 } else { 1..5 } {
        let themes = std::array::from_fn(|i| if i == at { LightWithoutRow } else { Light });
        let hits = opening(themes);
        assert_eq!(hits.len(), 1, "at {at}: {hits:?}");
        assert_eq!((hits[0].index, hits[0].frames), (at, 1));
        // 48 rows high and nearly as wide as the window.
        assert!(hits[0].pixels > 15_000, "{hits:?}");
    }
}

/// A window that jumps far away is not compared with where it was, and the
/// report does not count the pair as if it had been.
#[test]
fn a_jump_ends_the_sequence_and_is_reported() {
    let [x, y, width, height] = HERE;
    let there = [x + 5 * width, y, width, height];
    let places = [HERE, HERE, HERE, there, there, there];
    let shots = (0..6).map(|i| shot(i as u64 * 16, places[i], square(false)));
    let report = report("jump", shots.collect(), &options());
    assert_eq!((report.pairs, report.judged, report.jumps), (4, 2, 1));
    assert_eq!(report.blips, []);
}

/// The second of two lit frames is missing. Without the gap, the frames around
/// it would look like plain, lit, plain: a blip.
#[test]
fn a_gap_ends_the_sequence_and_is_reported() {
    const BIG: i32 = 1500;
    let picture = |lit: bool| {
        let mut pixels = [90, 90, 90, 255].repeat((BIG * BIG) as usize);
        if lit {
            fill(&mut pixels, BIG, [10, 20, 30, 20], [250, 180, 60, 255]);
        }
        Frame::from_bgra(BIG as u32, BIG as u32, [96.0; 2], pixels).unwrap()
    };
    let run = |missing: bool| {
        let temp = Temp::new("gap");
        let mut writer = RecordingWriter::create(&temp.0, u64::MAX).unwrap();
        let place = Placement {
            window: 1,
            x: 0,
            y: 0,
            visible: true,
        };
        let frames: Vec<_> = (0..11).map(|i| picture(i == 7 || i == 8)).collect();
        for (i, frame) in frames.into_iter().enumerate() {
            writer.drain();
            if missing && i == 8 {
                writer.skip(place.window);
                continue;
            }
            let time = Duration::from_millis(i as u64 * 10);
            writer.push(time, place, None, frame).unwrap();
        }
        let dropped = writer.finish().unwrap().dropped;
        let report = check(&mut RecordingReader::open(&temp.0).unwrap(), &options()).unwrap();
        (dropped, report)
    };
    let (dropped, report) = run(false);
    assert_eq!((dropped, report.gaps, report.pairs), (0, 0, 10));
    assert_eq!(report.blips.len(), 1);
    assert_eq!((report.blips[0].index, report.blips[0].frames), (7, 2));
    let (dropped, report) = run(true);
    assert_eq!((dropped, report.gaps, report.pairs), (1, 1, 8));
    assert_eq!(report.blips, []);
}
