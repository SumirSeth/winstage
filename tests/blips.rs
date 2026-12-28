//! What counts as a blip, on small pictures.
#[path = "support/recorded.rs"]
mod recorded;

use recorded::{blips, options};
use std::time::Duration;
use winstage::{Frame, Rect};

fn frame(values: &[u8]) -> Frame {
    let bgra = values
        .iter()
        .flat_map(|&luma| [luma, luma, luma, 255])
        .collect();
    Frame::from_bgra(values.len() as u32, 1, [96.0; 2], bgra).unwrap()
}

fn record(values: &[&[u8]]) -> Vec<Frame> {
    values.iter().map(|values| frame(values)).collect()
}

#[test]
fn motion_fades_and_lasting_changes_pass() {
    let motion = record(&[
        &[255, 0, 0, 0],
        &[0, 255, 0, 0],
        &[0, 0, 255, 0],
        &[0, 0, 0, 255],
    ]);
    let fade = record(&[&[0, 0], &[60, 60], &[120, 120], &[180, 180]]);
    let lasting = record(&[&[0, 0], &[255, 255], &[255, 255], &[255, 255]]);
    for recording in [motion, fade, lasting] {
        assert!(blips(recording, &options(3, 1, 0)).is_empty());
    }
}

#[test]
fn blank_frame_and_one_frame_shift_are_reported() {
    let blank = record(&[&[255, 255, 0], &[0, 0, 0], &[255, 255, 0]]);
    let shift = record(&[&[255, 255, 0], &[0, 255, 255], &[255, 255, 0]]);
    for (recording, width) in [(blank, 2), (shift, 3)] {
        let hits = blips(recording, &options(1, 1, 0));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].index, 1);
        assert_eq!(hits[0].time, Duration::from_millis(7));
        assert_eq!(hits[0].frames, 1);
        assert_eq!(hits[0].pixels, 2);
        assert_eq!(hits[0].bounds, Rect::new(0, 0, width, 1));
    }
}

#[test]
fn multi_frame_caret_can_be_ignored() {
    let caret = || record(&[&[0, 200], &[255, 200], &[255, 200], &[0, 200]]);
    assert!(blips(caret(), &options(1, 1, 0)).is_empty());
    let mut two = options(2, 1, 0);
    let hits = blips(caret(), &two);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].frames, 2);
    two.ignore = vec![[0, 0, 1, 1]];
    assert!(blips(caret(), &two).is_empty());
}

fn scene(width: usize, height: usize, draw: impl FnOnce(&mut [u8])) -> Frame {
    let mut pixels = vec![255; width * height * 4];
    draw(&mut pixels);
    Frame::from_bgra(width as u32, height as u32, [96.0; 2], pixels).unwrap()
}

fn paint(pixels: &mut [u8], pitch: usize, rect: Rect, color: [u8; 4]) {
    for y in rect.y..rect.y + rect.height as i32 {
        let start = (y as usize * pitch + rect.x as usize) * 4;
        let end = start + rect.width as usize * 4;
        for pixel in pixels[start..end].as_chunks_mut::<4>().0 {
            *pixel = color;
        }
    }
}

const BLACK: [u8; 4] = [0, 0, 0, 255];
const MAGENTA: [u8; 4] = [255, 0, 255, 255];

fn slide(xs: &[i32], flash: impl Fn(usize, i32, &mut [u8])) -> Vec<Frame> {
    xs.iter()
        .enumerate()
        .map(|(i, &x)| {
            scene(112, 48, |pixels| {
                paint(pixels, 112, Rect::new(x, 16, 12, 10), BLACK);
                flash(i, x, pixels);
            })
        })
        .collect()
}

#[test]
fn fast_movers_and_ease_out_overshoot_are_motion() {
    for xs in [
        &[3, 23, 43, 63, 83][..],
        &[3, 13, 20, 24, 26, 27, 26, 26, 26][..],
        &[3, 13, 20, 24, 26, 27, 28, 28, 27, 26, 26][..],
    ] {
        let run = slide(xs, |_, _, _| {});
        let hits = blips(run, &options(3, 1, 0));
        assert!(hits.is_empty(), "{xs:?}: {hits:?}");
    }
}

#[test]
fn local_flashes_survive_unrelated_motion_and_an_overlay() {
    for duration in 1..=3 {
        for overlay in [false, true] {
            let bounds = if overlay {
                Rect::new(24, 14, 24, 14)
            } else {
                Rect::new(62, 4, 14, 8)
            };
            let run = slide(&[18, 19, 20, 21, 22, 23, 24, 25], |i, _, pixels| {
                if (2..2 + duration).contains(&i) {
                    paint(pixels, 112, bounds, MAGENTA);
                }
            });
            let hits = blips(run, &options(3, 1, 0));
            assert_eq!(
                hits.len(),
                1,
                "duration {duration}, overlay {overlay}: {hits:?}"
            );
            assert_eq!(hits[0].index, 2);
            assert_eq!(hits[0].frames, duration);
            assert_eq!(hits[0].bounds, bounds);
            assert_eq!(hits[0].pixels, (bounds.width * bounds.height) as usize);
        }
    }
}

#[test]
fn detects_blank_or_wrong_picture_during_motion() {
    for color in [BLACK, MAGENTA] {
        let run = slide(&[4, 8, 12, 16, 20, 24, 28], |i, _, pixels| {
            if i == 3 {
                paint(pixels, 112, Rect::new(0, 0, 112, 48), color);
            }
        });
        let hits = blips(run, &options(1, 1, 0));
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].index, 3);
        assert_eq!(hits[0].bounds, Rect::new(0, 0, 112, 48));
        assert!(hits[0].pixels > 5000);
    }
}

#[test]
fn detects_content_shift_during_a_smooth_slide() {
    let run = slide(&[3, 4, 5, 6, 11, 8, 9, 10], |_, _, _| {});
    let hits = blips(run, &options(1, 1, 0));
    assert!(!hits.is_empty());
    assert!(
        hits.iter().all(|hit| hit.index == 4 && hit.frames == 1),
        "{hits:?}"
    );
    assert_eq!(hits.iter().map(|hit| hit.pixels).sum::<usize>(), 60);
}

#[test]
fn separates_disjoint_flashes_in_the_same_frame() {
    let run = slide(&[4, 5, 6, 7, 8], |i, _, pixels| {
        if i == 2 {
            paint(pixels, 112, Rect::new(65, 2, 12, 8), MAGENTA);
            paint(pixels, 112, Rect::new(90, 31, 8, 8), BLACK);
        }
    });
    let hits = blips(run, &options(1, 1, 0));
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0].bounds, Rect::new(65, 2, 12, 8));
    assert_eq!(hits[1].bounds, Rect::new(90, 31, 8, 8));
}
