//! Checks frames as if an app had drawn them: through a recording on disk.
use std::{path::PathBuf, time::Duration};
use winstage::{Blip, CheckOptions, Frame, Placement, RecordingReader, RecordingWriter, check};

/// Removed again, also when a test fails.
pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(name: &str) -> Self {
        let thread = std::thread::current().id();
        let file = format!("winstage-{}-{thread:?}-{name}.wsr", std::process::id());
        Self(std::env::temp_dir().join(file))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Of any length in time.
#[allow(dead_code)]
pub fn options(max_frames: usize, min_pixels: u32, tolerance: u8) -> CheckOptions {
    let mut options = CheckOptions::default();
    options.max_frames = max_frames;
    options.max_time = Duration::MAX;
    options.min_pixels = min_pixels;
    options.tolerance = tolerance;
    options
}

/// The frames of one window at 0, 0, one every 7 ms.
#[allow(dead_code)]
pub fn blips(frames: Vec<Frame>, options: &CheckOptions) -> Vec<Blip> {
    let temp = Temp::new("frames");
    let mut writer = RecordingWriter::create(&temp.0, u64::MAX).unwrap();
    let place = Placement {
        window: 0,
        x: 0,
        y: 0,
        visible: true,
    };
    for (index, frame) in frames.into_iter().enumerate() {
        writer.drain();
        let time = Duration::from_millis(7 * index as u64);
        let pushed = writer.push(time, place, None, frame).unwrap();
        assert_eq!(pushed, Some(index));
    }
    writer.finish().unwrap();
    let mut reader = RecordingReader::open(&temp.0).unwrap();
    check(&mut reader, options).unwrap().blips
}
