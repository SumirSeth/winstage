#![doc = include_str!("../README.md")]

mod frame;
mod recorder;
mod recording;

#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod driver;
#[cfg(windows)]
pub mod hidden_desktop;
#[cfg(windows)]
mod probe;
#[cfg(windows)]
mod send;
#[cfg(windows)]
mod steps;

#[cfg(windows)]
pub use capture::SwapChainAlpha;
#[cfg(windows)]
pub use driver::{Action, Control, Driver, Step};
pub use frame::{Frame, Rect};
#[cfg(windows)]
#[doc(hidden)]
pub use probe::PROTOCOL as PROBE_PROTOCOL;
#[cfg(windows)]
pub use probe::Probe;
pub use recorder::Blip;
pub use recording::{
    CheckOptions, FrameInfo, Placement, RecordingReader, RecordingWriter, Report, Summary, check,
};
#[cfg(windows)]
pub use send::{KEYS, send};

/// For the state of a [`Control`].
pub use serde_json::{Value, json};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn invalid(message: impl Into<String>) -> Box<dyn std::error::Error + Send + Sync> {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message.into()).into()
}
