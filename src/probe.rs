use std::{
    cell::RefCell,
    ffi::c_void,
    fs::File,
    io::Write,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use windows::{
    Win32::{
        Foundation::{HWND, POINT},
        Graphics::Gdi::ClientToScreen,
        UI::WindowsAndMessaging::{IsIconic, IsWindow, IsWindowVisible},
    },
    core::Error,
};

use crate::{
    Frame, Placement, RecordingWriter, Result, SwapChainAlpha,
    hidden_desktop::require_probe_desktop, invalid,
};

const RECORDING_LIMIT: u64 = 1024 * 1024 * 1024;

/// What the app and the command say to each other. The command refuses another one.
pub const PROTOCOL: u32 = 1;

/// The name of this section in the app's file tells the command, before the
/// app has started, that it will get in touch.
#[unsafe(link_section = ".wstage")]
#[used]
static MARK: u32 = PROTOCOL;

/// The app side of a session, used on the app's UI thread.
///
/// The hooks `d2d`, `swap_chain` and `frame` return nothing: a capture that
/// fails must not disturb the app. The command gets the first error and the
/// number of them, and the next frame is tried again.
///
/// Call [`finish`](Self::finish) after the app's message loop. A `Probe` in a
/// `thread_local!` is dropped too late to save the last frames.
///
/// Keep this separate from the driver's mutable state. The driver can dispatch
/// window messages from a step, and the window procedure can call the hooks
/// through a shared reference. Show windows normally on the hidden desktop
/// so rendering and animation use the application's visible-window paths.
pub struct Probe {
    pub(crate) shared: Shared,
}

/// Shared with the steps, which `start` leaves to the message loop.
#[derive(Clone)]
pub(crate) struct Shared(Rc<RefCell<State>>);

struct State {
    /// To the command, until `start` takes it.
    pipe: Option<File>,
    start: Instant,
    writer: Option<RecordingWriter>,
    picture: Option<Wanted>,
    /// When the app last drew or was told to do something.
    busy: Instant,
    /// The first one.
    error: Option<String>,
    /// Frames that a hook could not capture.
    failed: usize,
    finished: bool,
}

struct Wanted {
    label: String,
    /// Any window's when absent.
    window: Option<u64>,
    frame: Option<Frame>,
    /// Why no frame has come so far.
    failure: Option<String>,
}

pub(crate) enum Picture {
    Taken(Frame),
    Failed(String),
    Missing,
}

impl Probe {
    /// None unless the winstage command started this process. Call it early,
    /// before the app starts other processes: it takes the WINSTAGE variables
    /// out of the environment, so that those do not take part as well.
    pub fn from_env() -> Result<Option<Self>> {
        const PIPE_BUSY: i32 = 231;
        std::hint::black_box(&MARK);
        let Some(name) = std::env::var_os("WINSTAGE_PIPE") else {
            return Ok(None);
        };
        let record = std::env::var_os("WINSTAGE_RECORD").map(PathBuf::from);
        for name in ["WINSTAGE_PIPE", "WINSTAGE_RECORD"] {
            // Safe on Windows, whatever other threads do with the environment.
            unsafe { std::env::remove_var(name) };
        }
        require_probe_desktop().map_err(|error| {
            invalid(format!(
                "WINSTAGE_PIPE is set, but {error}. Start the app with winstage open"
            ))
        })?;
        let mut pipe = match File::options().read(true).write(true).open(&name) {
            Ok(pipe) => pipe,
            // A process that got the variables another way finds it taken.
            Err(error) if error.raw_os_error() == Some(PIPE_BUSY) => return Ok(None),
            Err(error) => {
                return Err(invalid(format!(
                    "cannot reach the winstage command through {}: {error}",
                    name.display()
                )));
            }
        };
        let mut state = State {
            pipe: None,
            start: Instant::now(),
            writer: None,
            picture: None,
            busy: Instant::now(),
            error: None,
            failed: 0,
            finished: false,
        };
        let recorder = record.map(|path| RecordingWriter::create(path, RECORDING_LIMIT));
        let mut hello = json!({ "winstage": PROTOCOL });
        match recorder {
            Some(Err(error)) => {
                hello["error"] = json!(error.to_string());
                writeln!(pipe, "{hello}")?;
                return Err(error);
            }
            recorder => state.writer = recorder.transpose()?,
        }
        writeln!(pipe, "{hello}")?;
        state.pipe = Some(pipe);
        Ok(Some(Self {
            shared: Shared(Rc::new(RefCell::new(state))),
        }))
    }

    /// Capture a Direct2D frame if a recording or picture needs it.
    ///
    /// `target` is the render target's interface pointer and `hwnd` the window
    /// it draws to: `probe.d2d(target.as_raw(), hwnd.0)`. Both are plain
    /// pointers, so any version of the `windows` crate fits.
    ///
    /// # Safety
    /// `target` must be null or point to a live COM object. Call between BeginDraw and EndDraw, outside layers, with no outstanding DC.
    pub unsafe fn d2d(&self, target: *mut c_void, hwnd: *mut c_void) {
        self.submit(
            || Placement::of(hwnd),
            || unsafe { Frame::from_d2d(target) },
        );
    }

    /// Capture a swap-chain frame if a recording or picture needs it.
    ///
    /// `chain` is the swap chain's interface pointer, as for [`d2d`](Self::d2d).
    ///
    /// # Safety
    /// `chain` must be null or point to a live COM object. Call before Present,
    /// after EndDraw if applicable. The caller must serialize access to the
    /// swap chain and the D3D11 immediate context.
    pub unsafe fn swap_chain(
        &self,
        chain: *mut c_void,
        hwnd: *mut c_void,
        dpi: [f32; 2],
        alpha: SwapChainAlpha,
    ) {
        self.submit(
            || Placement::of(hwnd),
            || unsafe { Frame::from_swap_chain(chain, dpi, alpha) },
        );
    }

    /// Submit a frame from any other renderer, as it is presented.
    pub fn frame(&self, frame: Frame, placement: Placement) {
        self.submit(|| Ok(placement), || Ok(frame));
    }

    /// Whether the next frame is recorded or becomes a picture. Ask before each
    /// frame where reading the pixels back is slow: that also tells winstage
    /// that the app draws. `d2d` and `swap_chain` ask by themselves.
    pub fn wants_frame(&self) -> bool {
        // Borrowed: a hook ran inside a hook.
        let state = self.shared.0.try_borrow_mut();
        state.is_ok_and(|mut state| {
            state.has_drawn();
            state.wants_frame()
        })
    }

    fn submit(
        &self,
        placement: impl FnOnce() -> Result<Placement>,
        frame: impl FnOnce() -> Result<Frame>,
    ) {
        let Ok(mut state) = self.shared.0.try_borrow_mut() else {
            return;
        };
        state.has_drawn();
        if !state.wants_frame() {
            return;
        }
        let time = state.start.elapsed();
        let mut window = None;
        let result = placement().and_then(|placement| {
            window = Some(placement.window);
            state.submit(time, frame()?, placement)
        });
        let Err(error) = result else {
            return;
        };
        state.failed += 1;
        if let (Some(writer), Some(window)) = (&mut state.writer, window) {
            writer.skip(window);
        }
        if let Some(picture) = &mut state.picture {
            picture.failure = Some(error.to_string());
        }
        state.error.get_or_insert_with(|| error.to_string());
    }

    /// Close the recording. Also runs on drop.
    pub fn finish(&self) -> Result<()> {
        self.shared.finish()
    }
}

impl Placement {
    /// Where the client area of the window `hwnd` is now, and whether it is
    /// shown. For [`Probe::frame`].
    pub fn of(hwnd: *mut c_void) -> Result<Self> {
        let hwnd = HWND(hwnd);
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return Err(invalid(
                "the hook got something that is not an open window. Pass the HWND that shows the frame, after the render target.",
            ));
        }
        let mut point = POINT::default();
        if !unsafe { ClientToScreen(hwnd, &mut point) }.as_bool() {
            return Err(invalid(format!(
                "ClientToScreen failed: {}",
                Error::from_thread()
            )));
        }
        Ok(Self {
            window: hwnd.0 as usize as u64,
            x: point.x,
            y: point.y,
            visible: unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() },
        })
    }
}

impl Shared {
    pub(crate) fn take_pipe(&self) -> Option<File> {
        self.0.borrow_mut().pipe.take()
    }

    pub(crate) fn finish(&self) -> Result<()> {
        let mut state = self.0.borrow_mut();
        state.finished = true;
        match state.writer.take() {
            Some(writer) => writer.finish().map(|_| ()),
            None => Ok(()),
        }
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.0.borrow().finished
    }

    pub(crate) fn set_busy(&self) {
        self.0.borrow_mut().busy = Instant::now();
    }

    /// How long the app has not drawn and has not been told to do anything.
    pub(crate) fn quiet_for(&self) -> Duration {
        self.0.borrow().busy.elapsed()
    }

    /// The next frame a hook gets becomes a picture.
    pub(crate) fn expect_picture(&self, label: &str, window: Option<u64>) {
        self.0.borrow_mut().picture = Some(Wanted {
            label: label.into(),
            window,
            frame: None,
            failure: None,
        });
    }

    /// The expected picture is there, or its frame could not be captured and
    /// the app, which has `settled`, draws no other.
    pub(crate) fn picture_is_settled(&self, settled: bool) -> bool {
        self.0
            .borrow()
            .picture
            .as_ref()
            .is_none_or(|picture| picture.frame.is_some() || settled && picture.failure.is_some())
    }

    pub(crate) fn end_picture(&self) -> Picture {
        match self.0.borrow_mut().picture.take() {
            Some(Wanted {
                frame: Some(frame), ..
            }) => Picture::Taken(frame),
            Some(Wanted {
                failure: Some(cause),
                ..
            }) => Picture::Failed(cause),
            _ => Picture::Missing,
        }
    }

    /// What goes along with every answer. `start` is when its work began.
    pub(crate) fn complete(&self, answer: &mut Value, start: Instant) {
        let state = self.0.borrow();
        let ms = |time: Duration| json!(time.as_secs_f64() * 1000.0);
        // On the clock of the recording.
        answer["at"] = ms(start.saturating_duration_since(state.start));
        answer["ms"] = ms(start.elapsed());
        if state.failed > 0 {
            answer["failed"] = json!(state.failed);
            answer["cause"] = json!(state.error);
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

impl State {
    fn has_drawn(&mut self) {
        // A frame that was asked for says nothing about the app.
        if self.picture.is_none() {
            self.busy = Instant::now();
        }
    }

    fn wants_frame(&self) -> bool {
        let picture = self.picture.as_ref();
        !self.finished
            && (self.writer.is_some() || picture.is_some_and(|picture| picture.frame.is_none()))
    }

    fn submit(&mut self, time: Duration, frame: Frame, placement: Placement) -> Result<()> {
        let mut picture = self.picture.as_mut().filter(|picture| {
            picture.frame.is_none()
                && picture
                    .window
                    .is_none_or(|window| window == placement.window)
        });
        if let Some(writer) = &mut self.writer {
            if let Some(picture) = &mut picture {
                let [width, height] = frame.size();
                let copy = Frame::from_bgra(width, height, frame.dpi(), frame.bgra().to_vec())?;
                picture.frame = Some(copy);
            }
            let label = picture.map(|picture| picture.label.as_str());
            writer.push(time, placement, label, frame)?;
        } else if let Some(picture) = picture {
            picture.frame = Some(frame);
        }
        Ok(())
    }
}
