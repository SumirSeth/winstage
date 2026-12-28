use std::time::Duration;

use crate::Rect;

pub(crate) mod blips;

/// Pixels that changed for a frame or two and then went back.
#[derive(Debug, PartialEq, Eq)]
pub struct Blip {
    pub window: u64,
    /// The first frame that shows it.
    pub index: usize,
    pub time: Duration,
    /// How many frames show it.
    pub frames: usize,
    /// Where on screen, at the first frame.
    pub bounds: Rect,
    pub pixels: usize,
}

impl Blip {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "window": self.window,
            "index": self.index, "time_ms": self.time.as_secs_f64() * 1000.0,
            "frames": self.frames, "bounds": self.bounds.to_json(), "pixels": self.pixels
        })
    }
}
