//! The recording file: what is written comes back, and a cut, damaged or
//! hostile file gives an error or a shorter recording, never a panic.
#[path = "support/recorded.rs"]
mod recorded;

use recorded::Temp;
use std::{io::Cursor, path::PathBuf, time::Duration};
use winstage::{Frame, Placement, RecordingReader, RecordingWriter, Summary};

fn noise(len: usize, mut seed: u32) -> Vec<u8> {
    (0..len)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        })
        .collect()
}

fn place(window: u64, x: i32, y: i32) -> Placement {
    Placement {
        window,
        x,
        y,
        visible: true,
    }
}

/// A flat picture with a noisy block whose place depends on `step`.
fn picture(width: u32, height: u32, step: u32) -> Vec<u8> {
    let mut pixels = vec![40; (width * height * 4) as usize];
    let block = noise(4 * 4 * 4, step / 2);
    for y in 0..4.min(height) {
        for x in 0..4.min(width) {
            let at = ((y * width + (x + step / 2) % width) * 4) as usize;
            pixels[at..at + 4].copy_from_slice(&block[(y * 4 + x) as usize * 4..][..4]);
        }
    }
    pixels
}

type Expected = Vec<(Placement, [u32; 2], Vec<u8>)>;

/// Two windows, a size change, equal neighbours, labels and a hidden frame.
fn write_mixed(path: &PathBuf, count: u32, scale: u32) -> (Expected, Summary) {
    let mut writer = RecordingWriter::create(path, u64::MAX).unwrap();
    let mut expected = Vec::new();
    for i in 0..count {
        let window = u64::from(i % 3 == 2) + 7;
        let [width, height] = if i < count / 2 { [9, 5] } else { [6, 7] }.map(|side| side * scale);
        let pixels = picture(width, height, i);
        let placement = Placement {
            visible: i != 4,
            ..place(window, i as i32 - 3, -(i as i32))
        };
        let label = (i % 4 == 1).then(|| format!("step {i} é"));
        let frame = Frame::from_bgra(width, height, [96.0, 120.0], pixels.clone()).unwrap();
        let time = Duration::from_micros(u64::from(i) * 6944);
        writer.drain();
        let index = writer
            .push(time, placement, label.as_deref(), frame)
            .unwrap();
        assert_eq!(index, Some(i as usize));
        expected.push((placement, [width, height], pixels));
    }
    (expected, writer.finish().unwrap())
}

#[test]
fn frames_come_back_in_any_order() {
    let temp = Temp::new("mixed");
    let (expected, summary) = write_mixed(&temp.0, 200, 10);
    assert_eq!((summary.frames, summary.dropped), (200, 0));
    let mut reader = RecordingReader::open(&temp.0).unwrap();
    assert!(reader.complete());
    assert_eq!(reader.dropped(), 0);
    assert_eq!(reader.info().len(), 200);
    for (i, info) in reader.info().iter().enumerate() {
        assert_eq!(info.index, i);
        assert_eq!(info.time, Duration::from_micros(i as u64 * 6944));
        assert_eq!(info.placement, expected[i].0);
        assert_eq!(info.size, expected[i].1);
        assert_eq!(info.size, if i < 100 { [90, 50] } else { [60, 70] });
        assert_eq!(info.dpi, [96.0, 120.0]);
        let label = (i % 4 == 1).then(|| format!("step {i} é"));
        assert_eq!(info.label, label);
        assert_eq!(info.dropped_before, 0);
    }
    let order = (0..200)
        .chain((0..200).rev())
        .chain((0..600).map(|i| i * 37 % 200));
    for i in order {
        let frame = reader.frame(i).unwrap();
        assert_eq!(frame.size(), expected[i].1);
        assert_eq!(frame.bgra(), expected[i].2, "frame {i}");
    }
    assert!(reader.frame(200).is_err());
    // Nearly equal neighbours cost little: raw, this is 3.5 MB.
    let size = std::fs::metadata(&temp.0).unwrap().len();
    assert!(size < 60_000, "{size}");
}

#[test]
fn a_recording_cut_anywhere_opens_up_to_its_last_whole_frame() {
    let temp = Temp::new("cut");
    let (expected, _) = write_mixed(&temp.0, 12, 1);
    let whole = std::fs::read(&temp.0).unwrap();
    let mut last = 0;
    for len in 12..whole.len() {
        let mut reader = RecordingReader::from_reader(Cursor::new(whole[..len].to_vec())).unwrap();
        assert!(!reader.complete(), "cut at {len}");
        let count = reader.info().len();
        assert!(count >= last && count <= 12);
        last = count;
        for (i, expected) in expected.iter().enumerate().take(count) {
            assert_eq!(reader.frame(i).unwrap().bgra(), expected.2);
        }
    }
    assert_eq!(last, 12);
    for len in 0..12 {
        assert!(RecordingReader::from_reader(Cursor::new(whole[..len].to_vec())).is_err());
    }
    // The same from a file, cut inside its last frame.
    std::fs::write(&temp.0, &whole[..whole.len() - 40]).unwrap();
    let mut reader = RecordingReader::open(&temp.0).unwrap();
    assert_eq!(reader.info().len(), 11);
    assert_eq!(reader.frame(10).unwrap().bgra(), expected[10].2);
}

#[test]
fn damage_is_an_error() {
    let temp = Temp::new("damage");
    write_mixed(&temp.0, 12, 1);
    let whole = std::fs::read(&temp.0).unwrap();
    for at in 0..whole.len() {
        let mut bytes = whole.clone();
        bytes[at] ^= 0x41;
        let read_all = RecordingReader::from_reader(Cursor::new(bytes)).and_then(|mut reader| {
            for i in 0..reader.info().len() {
                reader.frame(i)?;
            }
            Ok(reader.info().len())
        });
        assert!(read_all.is_err(), "byte {at} changed: {read_all:?}");
    }
    let mut bytes = whole.clone();
    bytes.push(0);
    assert!(RecordingReader::from_reader(Cursor::new(bytes)).is_err());
}

#[test]
fn garbage_never_panics_or_allocates_much() {
    let temp = Temp::new("garbage");
    write_mixed(&temp.0, 6, 1);
    let whole = std::fs::read(&temp.0).unwrap();
    // Checksums stop most garbage at the door, so this mainly shows no panic.
    for seed in 0..300u32 {
        let mut bytes = whole.clone();
        let junk = noise(40, seed);
        let at = 12 + (seed as usize * 131) % (bytes.len() - 52);
        bytes[at..at + 40].copy_from_slice(&junk);
        bytes.truncate(bytes.len() - (seed as usize % 7) * 9);
        if let Ok(mut reader) = RecordingReader::from_reader(Cursor::new(bytes)) {
            for i in 0..reader.info().len() {
                let _ = reader.frame(i);
            }
        }
    }
    let newer = b"winrec\r\n\x02\0\0\0".to_vec();
    assert!(RecordingReader::from_reader(Cursor::new(newer)).is_err());
    assert!(RecordingReader::from_reader(Cursor::new(noise(4000, 5))).is_err());
}

#[test]
fn the_writer_refuses_what_a_reader_would_reject() {
    let temp = Temp::new("refuse");
    let mut writer = RecordingWriter::create(&temp.0, u64::MAX).unwrap();
    let frame = || Frame::from_bgra(1, 1, [96.0; 2], vec![0; 4]).unwrap();
    for far in [place(1, i32::MAX, 0), place(1, 0, i32::MIN)] {
        assert!(writer.push(Duration::ZERO, far, None, frame()).is_err());
    }
    let long = "x".repeat(70_000);
    let here = place(1, 0, 0);
    assert!(
        writer
            .push(Duration::ZERO, here, Some(&long), frame())
            .is_err()
    );
    assert!(writer.push(Duration::MAX, here, None, frame()).is_err());
    assert_eq!(writer.finish().unwrap(), Summary::default());
    assert_eq!(RecordingReader::open(&temp.0).unwrap().info().len(), 0);
}

#[test]
fn the_byte_limit_ends_the_recording() {
    let temp = Temp::new("limit");
    let mut writer = RecordingWriter::create(&temp.0, 20_000).unwrap();
    for i in 0..50u32 {
        let pixels = noise(32 * 32 * 4, i);
        let frame = Frame::from_bgra(32, 32, [96.0; 2], pixels).unwrap();
        let time = Duration::from_millis(u64::from(i));
        writer.push(time, place(1, 0, 0), None, frame).unwrap();
    }
    let summary = writer.finish().unwrap();
    assert_eq!(summary.frames + summary.dropped, 50);
    assert_eq!(summary.frames, 4);
    assert!(std::fs::metadata(&temp.0).unwrap().len() <= 20_000);
    let mut reader = RecordingReader::open(&temp.0).unwrap();
    assert!(reader.complete());
    assert_eq!(reader.info().len(), 4);
    assert_eq!(reader.dropped(), 46);
    assert_eq!(reader.frame(3).unwrap().bgra(), noise(32 * 32 * 4, 3));
}

#[test]
fn a_full_queue_drops_frames_and_marks_the_gap() {
    // The queue holds 64 MB, or eight frames if they are larger, and each of
    // these is 9 MB. The worker may write some during the burst, but not as
    // many as come. How many more than eight are kept is up to the disk.
    const SIDE: u32 = 1500;
    const BURST: u64 = 16;
    let temp = Temp::new("queue");
    let mut writer = RecordingWriter::create(&temp.0, u64::MAX).unwrap();
    let frame = |i: u64| {
        let mut pixels = vec![200; (SIDE * SIDE * 4) as usize];
        pixels[..8].copy_from_slice(&i.to_le_bytes());
        Frame::from_bgra(SIDE, SIDE, [96.0; 2], pixels).unwrap()
    };
    let burst: Vec<_> = (0..BURST).map(frame).collect();
    let mut kept = Vec::new();
    let mut slowest = Duration::ZERO;
    let mut push = |writer: &mut RecordingWriter, i: u64, window: u64, frame: Frame| {
        let time = Duration::from_millis(i);
        let start = std::time::Instant::now();
        let index = writer.push(time, place(window, 0, 0), None, frame).unwrap();
        slowest = slowest.max(start.elapsed());
        if let Some(index) = index {
            assert_eq!(index, kept.len());
            kept.push((i, window));
        }
    };
    for (i, frame) in burst.into_iter().enumerate() {
        push(&mut writer, i as u64, 1, frame);
    }
    // With room again, one frame for each window.
    writer.drain();
    push(&mut writer, BURST, 1, frame(BURST));
    writer.skip(2);
    push(&mut writer, BURST + 1, 2, frame(BURST + 1));
    let summary = writer.finish().unwrap();
    let first: Vec<_> = (0..8).map(|i| (i, 1)).collect();
    assert_eq!(kept[..8], first);
    assert_eq!(kept[kept.len() - 2..], [(BURST, 1), (BURST + 1, 2)]);
    // Two came after the burst, and the skipped one counts as dropped.
    let lost = BURST as usize + 2 - kept.len();
    assert!(lost > 0, "the queue was never full");
    assert_eq!((summary.frames, summary.dropped), (kept.len(), lost + 1));
    // Dropping a frame frees its 9 MB on the calling thread.
    assert!(slowest < Duration::from_millis(50), "{slowest:?}");

    let mut reader = RecordingReader::open(&temp.0).unwrap();
    assert_eq!(reader.dropped(), lost + 1);
    // The dropped frames of window 1 are no gap for window 2, which has one
    // that its app could not capture.
    let gaps: Vec<_> = reader
        .info()
        .iter()
        .map(|info| info.dropped_before)
        .collect();
    let mut expected = vec![0];
    let bursts = kept[..kept.len() - 1].windows(2);
    expected.extend(bursts.map(|pair| (pair[1].0 - pair[0].0) as usize - 1));
    expected.push(1);
    assert_eq!(gaps, expected);
    let after = reader.frame(kept.len() - 2).unwrap();
    assert_eq!(after.bgra()[..8], BURST.to_le_bytes());
}
