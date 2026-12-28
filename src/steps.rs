//! Doing what the command asks, from the app's own message loop.
//!
//! A thread of ours reads one request after another from the pipe. A hidden
//! window of ours gets a message every few milliseconds while there is one,
//! and does the next bit of work. So a step may open a menu or a dialog: its
//! message loop brings us those messages too, and the next steps go on.
//!
//! A request is one line of JSON, and so is the answer:
//!
//! - `{"do":"controls"}`: `{"controls":[...]}`
//! - `{"do":"step","step":"click:save"}`: `{}` once the app has handled it
//! - `{"do":"settle","ms":1000}`: `{"settled":true}` once it draws no more
//! - `{"do":"picture","label":"a","window":7}`: `{"width":2,"height":1,"dpi":[96,96]}`,
//!   and the BGRA bytes after the line. Without a window, any window's frame does.
//! - `{"do":"finish"}`: `{}` once the recording is closed
//!
//! Each answer has `at` and `ms`, when the work began and how long it took,
//! `error` if it failed, and `failed` with a `cause` if frames were lost so
//! far. `{"closing":true}` is the last one: the message loop has ended.

use std::{
    cell::{Cell, RefCell},
    fs::File,
    io::{BufRead, BufReader, Write},
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

use crate::{
    Driver, Frame, Probe, Result, Step, invalid,
    probe::{Picture, Shared},
};

/// How long a step waits for what it caused, once the app has handled its
/// messages. An app that draws all the time never runs out of messages.
const SETTLE: Duration = Duration::from_millis(100);
/// An app that has not drawn for this long has come to rest.
const QUIET: Duration = Duration::from_millis(40);
/// How long a picture waits for the app to draw.
const DRAW: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(4);

/// Time to look whether the running request is over.
const WORK: u32 = WM_APP;
/// Posted behind the messages of a step, so they have been handled.
const HANDLED: u32 = WM_APP + 1;
/// How long the last answer may take on its way. The app may close as soon as
/// the driver is dropped, and that would end the thread that writes it.
const WRITTEN: Duration = Duration::from_secs(2);
// In the `windows` crate this needs the whole common controls feature.
const WM_MOUSELEAVE: u32 = 0x02a3;

impl Probe {
    /// Let the winstage command use the app from now on. Returns at once.
    ///
    /// Call it on the UI thread once the window exists. The app needs no change
    /// to its loop, and drawing, timers and keys work as they always do.
    ///
    /// The driver is dropped when the command is done with the app, or when the
    /// thread ends. If the driver panics, the command gets the message and the
    /// process aborts.
    ///
    /// A picture uses the first hook reached after it is asked for, whichever
    /// window it is for. To capture a particular window, paint that one in
    /// [`Driver::paint`].
    pub fn start(&self, driver: impl Driver + 'static) -> Result<()> {
        let Some(pipe) = self.shared.take_pipe() else {
            return Err(invalid("start was called before"));
        };
        let (ask, requests) = channel();
        let (reply, replies) = channel();
        let ticking = Arc::new(AtomicBool::new(false));
        let window = unsafe {
            let instance = GetModuleHandleW(None)?;
            // Fails when an earlier call has registered it, which is fine.
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(work_proc),
                hInstance: instance.into(),
                lpszClassName: w!("winstage steps"),
                ..Default::default()
            });
            let window = CreateWindowExW(
                Default::default(),
                w!("winstage steps"),
                None,
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance.into()),
                None,
            )?;
            let work = Box::new(Work {
                ticking: ticking.clone(),
                handled: Cell::new(None),
                hover: SetWindowsHookExW(
                    WH_GETMESSAGE,
                    Some(keep_hover),
                    None,
                    GetCurrentThreadId(),
                )?,
                later: RefCell::new(Later {
                    shared: self.shared.clone(),
                    driver: Box::new(driver),
                    requests,
                    reply,
                    running: None,
                    begun: false,
                    since: Instant::now(),
                }),
            });
            SetWindowLongPtrW(window, GWLP_USERDATA, Box::into_raw(work) as isize);
            window.0 as usize
        };
        std::thread::Builder::new()
            .name("winstage".into())
            .spawn(move || {
                // An error means that the command is gone, and this app ends with it.
                let _ = serve(pipe, window, &ticking, &ask, &replies);
            })?;
        Ok(())
    }
}

/// Hands requests to the UI thread and its answers back, one at a time: a pipe
/// opened this way cannot be read and written at once.
fn serve(
    pipe: File,
    window: usize,
    ticking: &AtomicBool,
    ask: &Sender<Request>,
    replies: &Receiver<Reply>,
) -> Result<()> {
    let mut pipe = BufReader::new(pipe);
    let mut line = String::new();
    loop {
        line.clear();
        if pipe.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let answer = match Request::parse(&line) {
            Ok(request) => {
                let _ = ask.send(request);
                loop {
                    // Not a window timer: those wait until there is nothing to paint.
                    if !ticking.swap(true, SeqCst) && post(HWND(window as *mut _), WORK).is_err() {
                        break None;
                    }
                    match replies.recv_timeout(TICK) {
                        Ok(reply) => break Some(reply),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break None,
                    }
                }
            }
            Err(error) => Some(Reply::new(json!({ "error": error.to_string() }))),
        };
        let pipe = pipe.get_mut();
        let Some(reply) = answer else {
            writeln!(pipe, "{}", json!({ "closing": true }))?;
            return Ok(());
        };
        pipe.write_all(format!("{}\n", reply.answer).as_bytes())?;
        if let Some(frame) = reply.frame {
            pipe.write_all(frame.bgra())?;
        }
        drop(reply.written);
    }
}

enum Request {
    Controls,
    Step(Step),
    Settle(Duration),
    Picture { label: String, window: Option<u64> },
    Finish,
}

impl Request {
    fn parse(line: &str) -> Result<Self> {
        let request: Value = serde_json::from_str(line)?;
        let text = |name: &str| request[name].as_str().unwrap_or_default();
        Ok(match text("do") {
            "controls" => Self::Controls,
            "step" => Self::Step(text("step").parse()?),
            "settle" => Self::Settle(Duration::from_millis(
                request["ms"].as_u64().unwrap_or_default(),
            )),
            "picture" => Self::Picture {
                label: text("label").into(),
                window: request["window"].as_u64(),
            },
            "finish" => Self::Finish,
            other => return Err(invalid(format!("unknown request {other:?}"))),
        })
    }
}

struct Reply {
    /// Dropped with the reply, once that is written. See [`WRITTEN`].
    written: Option<Sender<()>>,
    answer: Value,
    frame: Option<Frame>,
}

impl Reply {
    fn new(answer: Value) -> Self {
        Self {
            written: None,
            answer,
            frame: None,
        }
    }
}

fn post(window: HWND, message: u32) -> Result<()> {
    unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0))? };
    Ok(())
}

/// An app that asked TrackMouseEvent for WM_MOUSELEAVE gets it at once, because
/// the real cursor is not on this desktop, and would drop a hover before it is
/// drawn. This hook is for our thread only.
unsafe extern "system" fn keep_hover(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let message = unsafe { &mut *(l.0 as *mut MSG) };
        if message.message == WM_MOUSELEAVE {
            message.message = WM_NULL;
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

struct Work {
    /// A WORK message is on its way.
    ticking: Arc<AtomicBool>,
    /// When the app had handled the messages of the running request.
    handled: Cell<Option<Instant>>,
    hover: HHOOK,
    later: RefCell<Later>,
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = unsafe { UnhookWindowsHookEx(self.hover) };
    }
}

struct Later {
    shared: Shared,
    driver: Box<dyn Driver>,
    requests: Receiver<Request>,
    reply: Sender<Reply>,
    running: Option<Request>,
    /// There has been a request.
    begun: bool,
    since: Instant,
}

impl Work {
    /// Answer the running request if it is over, or begin the next. True at the end.
    fn work(&self, window: HWND) -> bool {
        // A driver that runs a message loop of its own gets here again.
        let Ok(mut later) = self.later.try_borrow_mut() else {
            return false;
        };
        let later = &mut *later;
        if later.shared.is_finished() {
            return true;
        }
        if later.running.is_none() {
            let Ok(request) = later.requests.try_recv() else {
                return false;
            };
            if !std::mem::replace(&mut later.begun, true) {
                // Only now does the message loop run, and with it the app's timers.
                later.shared.set_busy();
            }
            later.since = Instant::now();
            self.handled.set(None);
            let begun = later.guard(|| later.begin(&request));
            if let Err(error) = begun.and_then(|()| post(window, HANDLED)) {
                later.answer(Reply::new(json!({ "error": error.to_string() })));
                return false;
            }
            later.running = Some(request);
        }
        let Some(request) = &later.running else {
            return false;
        };
        let waiting = unsafe { GetQueueStatus(QS_PAINT | QS_POSTMESSAGE | QS_TIMER) } >> 16;
        let idle = waiting & (QS_PAINT | QS_POSTMESSAGE).0 == 0;
        let settled = self
            .handled
            .get()
            .is_some_and(|handled| idle || handled.elapsed() >= SETTLE);
        let time = later.since.elapsed();
        // A timer that is due may be the next step of an animation.
        let quiet = waiting == 0 && later.shared.quiet_for() >= QUIET;
        let over = match request {
            Request::Controls | Request::Finish => true,
            Request::Step(_) => settled,
            Request::Settle(limit) => settled && quiet || time >= *limit,
            Request::Picture { .. } => later.shared.picture_is_settled(settled) || time >= DRAW,
        };
        if !over {
            return false;
        }
        let reply = match request {
            Request::Controls => {
                let controls = later.guard(|| later.driver.controls());
                let controls: Vec<_> = controls.iter().map(|control| control.to_json()).collect();
                Reply::new(json!({ "controls": controls }))
            }
            Request::Step(_) => {
                later.shared.set_busy();
                Reply::new(json!({}))
            }
            Request::Settle(_) => Reply::new(json!({ "settled": quiet })),
            Request::Picture { .. } => later.picture(),
            Request::Finish => Reply::new(match later.shared.finish() {
                Ok(()) => json!({}),
                Err(error) => json!({ "error": error.to_string() }),
            }),
        };
        if !matches!(request, Request::Finish) {
            later.answer(reply);
            return false;
        }
        let (written, wait) = channel();
        later.answer(Reply {
            written: Some(written),
            ..reply
        });
        let _ = wait.recv_timeout(WRITTEN);
        true
    }
}

unsafe extern "system" fn work_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Work;
    let Some(work) = (unsafe { pointer.as_ref() }) else {
        return unsafe { DefWindowProcW(hwnd, message, w, l) };
    };
    match message {
        WORK | HANDLED => {
            if message == WORK {
                work.ticking.store(false, SeqCst);
            } else {
                work.handled.set(Some(Instant::now()));
            }
            if work.work(hwnd) {
                let _ = unsafe { DestroyWindow(hwnd) };
            }
        }
        WM_NCDESTROY => unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(pointer));
        },
        _ => return unsafe { DefWindowProcW(hwnd, message, w, l) },
    }
    LRESULT(0)
}

impl Later {
    /// Do a request's work. Its effects may still be on their way when this returns.
    fn begin(&self, request: &Request) -> Result<()> {
        match request {
            Request::Step(Step::Action(action)) => self.driver.perform(action),
            Request::Step(step) => Err(invalid(format!("{step} is not for the app"))),
            Request::Picture { label, window } => {
                self.shared.expect_picture(label, *window);
                self.driver.paint();
                Ok(())
            }
            Request::Controls | Request::Settle(_) | Request::Finish => Ok(()),
        }
    }

    fn picture(&self) -> Reply {
        let frame = match self.shared.end_picture() {
            Picture::Taken(frame) => frame,
            Picture::Failed(cause) => return Reply::new(json!({ "error": cause })),
            Picture::Missing => {
                return Reply::new(json!({
                    "error": "the app drew no frame that a hook saw. Call a Probe hook where the app draws, and make Driver::paint ask for a new frame"
                }));
            }
        };
        let [width, height] = frame.size();
        Reply {
            written: None,
            answer: json!({ "width": width, "height": height, "dpi": frame.dpi() }),
            frame: Some(frame),
        }
    }

    fn answer(&mut self, mut reply: Reply) {
        self.running = None;
        self.shared.complete(&mut reply.answer, self.since);
        // Without the thread that takes it, the command is gone.
        let _ = self.reply.send(reply);
    }

    /// If the driver panics, tell the command why before passing it on.
    fn guard<T>(&self, work: impl FnOnce() -> T) -> T {
        catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|panic| {
            let message = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("unknown panic");
            let error = format!("driver panicked: {message}");
            let _ = self.reply.send(Reply::new(json!({ "error": error })));
            // The other thread needs a moment: the process ends next.
            std::thread::sleep(Duration::from_millis(200));
            resume_unwind(panic)
        })
    }
}
