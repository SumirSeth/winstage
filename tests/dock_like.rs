//! A dock-like strip: textured icons that slide, spread and bounce at
//! sub-pixel steps, with faults put into single frames.
#[path = "support/recorded.rs"]
mod recorded;

use winstage::{Blip, Frame};

const W: usize = 700;
const H: usize = 64;
/// Edges of moving icons gave false hits of up to 100 pixels here, and a
/// missing icon at least 1,300.
const MIN_PIXELS: u32 = 400;

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Dark,
    MissingIcon,
    Shifted(f32),
}

fn texture(icon: usize, x: i32, y: i32) -> f32 {
    if !(0..40).contains(&x) || !(0..40).contains(&y) {
        return -1.0;
    }
    let seed = (icon * 7919 + (x as usize / 5) * 104_729 + (y as usize / 5) * 1_299_709) % 251;
    60.0 + seed as f32 * 0.75
}

fn draw(positions: &[f32], fault: Fault) -> Frame {
    let mut luma = vec![0.0f32; W * H];
    for (i, value) in luma.iter_mut().enumerate() {
        *value = 38.0 + (i % W) as f32 * 0.02;
    }
    for (icon, &place) in positions.iter().enumerate() {
        if fault == Fault::MissingIcon && icon == 4 {
            continue;
        }
        let place = if let Fault::Shifted(by) = fault {
            place + by
        } else {
            place
        };
        let (left, part) = (place.floor() as i32, place.fract());
        for y in 0..40 {
            for x in 0..=40 {
                let at = left + x;
                if !(0..W as i32).contains(&at) {
                    continue;
                }
                let pixel = &mut luma[(y as usize + 12) * W + at as usize];
                let (a, b) = (texture(icon, x, y), texture(icon, x - 1, y));
                let a = if a < 0.0 { *pixel } else { a };
                let b = if b < 0.0 { *pixel } else { b };
                *pixel = a * (1.0 - part) + b * part;
            }
        }
    }
    let dim = if fault == Fault::Dark { 0.17 } else { 1.0 };
    let bgra = luma
        .iter()
        .flat_map(|l| {
            let l = (l * dim) as u8;
            [l, l, l, 255]
        })
        .collect();
    Frame::from_bgra(W as u32, H as u32, [96.0; 2], bgra).unwrap()
}

fn blips(place: impl Fn(usize, f32) -> f32, fault: Fault, at: usize) -> Vec<Blip> {
    let frames = (0..60usize).map(|frame| {
        let t = (frame as f32 / 40.0).min(1.0);
        let positions: Vec<_> = (0..11).map(|icon| place(icon, t)).collect();
        draw(&positions, if frame == at { fault } else { Fault::None })
    });
    recorded::blips(frames.collect(), &recorded::options(2, MIN_PIXELS, 12))
}

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}
fn slide(icon: usize, t: f32) -> f32 {
    30.0 + icon as f32 * 52.0 + 60.0 * ease(t)
}
fn spread(icon: usize, t: f32) -> f32 {
    350.0 + (icon as f32 - 5.0) * (46.0 + 12.0 * ease(t))
}
fn bounce(icon: usize, t: f32) -> f32 {
    30.0 + icon as f32 * 52.0 + 60.0 * (ease(t) + 0.08 * (t * std::f32::consts::PI).sin())
}
fn still(icon: usize, _: f32) -> f32 {
    30.0 + icon as f32 * 52.0
}

type Motion = fn(usize, f32) -> f32;
const MOTIONS: [(&str, Motion); 4] = [
    ("still", still),
    ("slide", slide),
    ("spread", spread),
    ("bounce", bounce),
];

#[test]
fn clean_motion_is_silent() {
    for (name, motion) in MOTIONS {
        assert_eq!(blips(motion, Fault::None, 0), [], "{name}");
    }
}

/// Without optimisation, the test runs a part of its cases.
fn cases<T>(all: &[T]) -> &[T] {
    &all[..if cfg!(debug_assertions) { 1 } else { all.len() }]
}

/// One test for each motion, so that they run side by side.
fn a_dark_frame_and_a_missing_icon_are_found(motion: Motion) {
    for fault in [Fault::Dark, Fault::MissingIcon] {
        for &at in cases(&[15, 3, 45]) {
            let hits: Vec<_> = blips(motion, fault, at)
                .iter()
                .map(|hit| (hit.index, hit.frames))
                .collect();
            assert_eq!(hits, [(at, 1)], "at {at}");
        }
    }
}

#[test]
fn a_dark_frame_and_a_missing_icon_are_found_while_still() {
    a_dark_frame_and_a_missing_icon_are_found(still);
}

#[test]
fn a_dark_frame_and_a_missing_icon_are_found_in_a_slide() {
    a_dark_frame_and_a_missing_icon_are_found(slide);
}

#[test]
fn a_dark_frame_and_a_missing_icon_are_found_in_a_spread() {
    a_dark_frame_and_a_missing_icon_are_found(spread);
}

#[test]
fn a_dark_frame_and_a_missing_icon_are_found_in_a_bounce() {
    a_dark_frame_and_a_missing_icon_are_found(bounce);
}

/// While the icons move fast, a shift of about one step passes as motion.
#[test]
fn a_shifted_frame_is_found_once_motion_slows() {
    for &(name, motion) in &MOTIONS[if cfg!(debug_assertions) { 2..4 } else { 0..4 }] {
        for &at in cases(&[45, 15]) {
            let hits = blips(motion, Fault::Shifted(6.0), at);
            assert!(hits.iter().any(|hit| hit.index == at), "{name} at {at}");
        }
    }
}
