//! Time and size of recording and checking. Run one at a time, optimised:
//!
//! ```text
//! cargo test --release --test bench -- --ignored --nocapture --test-threads 1
//! ```
//!
//! `write_*` leaves its recording in the temp folder for `check_*`, which
//! removes it. Each prints what it measured.
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use winstage::{CheckOptions, Frame, Placement, RecordingReader, RecordingWriter, Rect, check};

fn path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("winstage-bench-{name}.wsr"))
}

fn fill(pixels: &mut [u8], width: usize, [left, top, w, h]: [usize; 4], color: [u8; 4]) {
    for y in top..top + h {
        let row = &mut pixels[(y * width + left) * 4..][..w * 4];
        for pixel in row.as_chunks_mut::<4>().0 {
            *pixel = color;
        }
    }
}

/// A strip with a faint gradient and textured icons. One more slides two
/// pixels a frame for half of every 600 frames. Frame `flash` has a 20 by
/// 25 block.
fn strip(width: usize, height: usize, i: usize, flash: usize) -> Vec<u8> {
    let mut pixels = vec![0; width * height * 4];
    for (at, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let shade = 30 + (at % width * 20 / width) as u8;
        *pixel = [shade, shade, shade + 4, 255];
    }
    let slide = (i % 600).clamp(100, 400) - 100;
    for icon in 0..=width / 90 {
        let (left, top) = if icon == width / 90 {
            (20 + slide * 2, height * 2 / 3)
        } else {
            (20 + icon * 90, height / 4)
        };
        for block in 0..36 {
            let shade = 60 + ((icon * 31 + block * 17) % 180) as u8;
            let place = [left + block % 6 * 8, top + block / 6 * 8, 8, 8];
            fill(&mut pixels, width, place, [shade, shade / 2 + 60, 200, 255]);
        }
    }
    if i == flash {
        fill(
            &mut pixels,
            width,
            [width - 320, 21, 20, 25],
            [255, 0, 255, 255],
        );
    }
    pixels
}

fn write(name: &str, width: usize, height: usize, count: usize, flash: usize) {
    let path = path(name);
    let mut writer = RecordingWriter::create(&path, u64::MAX).unwrap();
    let placement = Placement {
        window: 1,
        x: 0,
        y: 680,
        visible: true,
    };
    let mut pushes = Vec::with_capacity(count);
    let start = Instant::now();
    let mut drawing = Duration::ZERO;
    for i in 0..count {
        let draw = Instant::now();
        let pixels = strip(width, height, i, flash);
        let frame = Frame::from_bgra(width as u32, height as u32, [96.0; 2], pixels).unwrap();
        drawing += draw.elapsed();
        // An app has a frame's time between pushes. Here the worker gets
        // only as long as it needs, to measure how long that is.
        writer.drain();
        let time = Duration::from_micros(6944 * i as u64);
        let push = Instant::now();
        let index = writer.push(time, placement, None, frame).unwrap();
        pushes.push(push.elapsed());
        assert_eq!(index, Some(i));
    }
    let summary = writer.finish().unwrap();
    let total = start.elapsed() - drawing;
    assert_eq!((summary.frames, summary.dropped), (count, 0));
    pushes.sort();
    let raw = (width * height * 4 * count) as f64 / 1e6;
    let size = std::fs::metadata(&path).unwrap().len() as f64 / 1e6;
    println!(
        "{name}: wrote {count} frames of {width}x{height} in {total:.2?} ({:.2?} a frame), \
         {size:.1} MB for {raw:.0} MB of pixels. push: typical {:?}, 99 in 100 under {:?}, worst {:?}",
        total / count as u32,
        pushes[count / 2],
        pushes[count * 99 / 100],
        pushes[count - 1],
    );
}

fn read_and_check(name: &str, count: usize, flash: usize) {
    let path = path(name);
    let start = Instant::now();
    let mut reader = RecordingReader::open(&path).unwrap();
    let opened = start.elapsed();
    assert_eq!(reader.info().len(), count);
    let mut options = CheckOptions::default();
    options.max_frames = 3;
    let hits = check(&mut reader, &options).unwrap().blips;
    let checked = start.elapsed() - opened;
    let start = Instant::now();
    for i in 0..count {
        reader.frame(i).unwrap();
    }
    let decoded = start.elapsed();
    drop(reader);
    std::fs::remove_file(path).unwrap();
    println!(
        "{name}: opened in {opened:.2?}, checked in {checked:.2?} ({:.2?} a frame), \
         read every frame in {decoded:.2?}",
        checked / count as u32
    );
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(
        (hits[0].index, hits[0].frames, hits[0].pixels),
        (flash, 1, 500)
    );
    assert_eq!(hits[0].bounds.y, 680 + 21);
    assert_eq!(hits[0].bounds, Rect::new(hits[0].bounds.x, 701, 20, 25));
}

#[test]
#[ignore = "benchmark"]
fn write_dock() {
    write("dock", 1920, 400, 600, 301);
}

#[test]
#[ignore = "benchmark"]
fn check_dock() {
    read_and_check("dock", 600, 301);
}

#[test]
#[ignore = "benchmark"]
fn write_panel() {
    write("panel", 700, 300, 3000, 1501);
}

#[test]
#[ignore = "benchmark"]
fn check_panel() {
    read_and_check("panel", 3000, 1501);
}

/// What a push costs when the frame is dropped: the frame is freed on the
/// calling thread.
#[test]
#[ignore = "benchmark"]
fn push_when_the_queue_is_full() {
    let path = path("full");
    let mut writer = RecordingWriter::create(&path, u64::MAX).unwrap();
    let placement = Placement {
        window: 1,
        x: 0,
        y: 0,
        visible: true,
    };
    let frames: Vec<_> = (0..60)
        .map(|i| {
            let mut pixels = vec![0u8; 1920 * 400 * 4];
            let mut seed = i as u32;
            for byte in &mut pixels {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *byte = (seed >> 24) as u8;
            }
            Frame::from_bgra(1920, 400, [96.0; 2], pixels).unwrap()
        })
        .collect();
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for (i, frame) in frames.into_iter().enumerate() {
        let push = Instant::now();
        let index = writer
            .push(Duration::from_millis(i as u64), placement, None, frame)
            .unwrap();
        let took = push.elapsed();
        if index.is_some() {
            kept.push(took);
        } else {
            dropped.push(took);
        }
    }
    let summary = writer.finish().unwrap();
    std::fs::remove_file(path).unwrap();
    kept.sort();
    dropped.sort();
    println!(
        "60 frames of 1920x400 noise at once: {} kept, {} dropped. push that keeps: typical {:?}, worst {:?}. \
         push that drops: typical {:?}, worst {:?}",
        summary.frames,
        summary.dropped,
        kept[kept.len() / 2],
        kept[kept.len() - 1],
        dropped[dropped.len() / 2],
        dropped[dropped.len() - 1],
    );
}
