//! The app's top-level windows on its desktop, and the watch that none of
//! them ever is on the user's, and that the user's desktop stays as it was.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::channel,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::*,
        System::{JobObjects::TerminateJobObject, StationsAndDesktops::*},
        UI::WindowsAndMessaging::*,
    },
    core::BOOL,
};

use super::{
    launch::pids,
    watch::{self, Ending, Harm, Known, State},
};

pub struct Found {
    pub hwnd: HWND,
    pub pid: u32,
    pub thread: u32,
    pub title: String,
    pub class: String,
    /// Where it is seen on the desktop, in physical pixels.
    pub rect: RECT,
    /// How much larger Windows counts it: left and top, right and bottom.
    pub margin: [i32; 2],
    pub owner: Option<HWND>,
    pub tool: bool,
    /// How many windows of the app are in front of it.
    pub behind: usize,
}

/// Every window of `desktop`, the topmost first.
pub fn all(desktop: HDESK) -> Vec<HWND> {
    unsafe extern "system" fn add(hwnd: HWND, list: LPARAM) -> BOOL {
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
        true.into()
    }
    let mut list: Vec<HWND> = Vec::new();
    let _ = unsafe {
        EnumDesktopWindows(
            Some(desktop),
            Some(add),
            LPARAM(&mut list as *mut Vec<HWND> as isize),
        )
    };
    list
}

pub fn owner_of(hwnd: HWND) -> (u32, u32) {
    let mut pid = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid, thread)
}

pub fn class_of(hwnd: HWND) -> String {
    let mut name = [0u16; 128];
    let length = unsafe { GetClassNameW(hwnd, &mut name) }.max(0) as usize;
    String::from_utf16_lossy(&name[..length])
}

/// Windows that Windows itself puts into an app's process: for the input
/// language, and the shadow of a menu. No part of the app.
pub const SYSTEMS: [&str; 5] = [
    "SysShadow",
    "UAC Input Indicator",
    "UAC_InputIndicatorOverlayWnd",
    "IME",
    "MSCTFIME UI",
];

/// The windows of these processes that can be seen, the topmost first.
pub fn visible(desktop: HDESK, pids: &[u32]) -> Vec<Found> {
    let mut found = Vec::new();
    for hwnd in all(desktop) {
        let (pid, thread) = owner_of(hwnd);
        if !pids.contains(&pid) || !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            continue;
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err()
            || rect.right <= rect.left
            || rect.bottom <= rect.top
        {
            continue;
        }
        // Read from the window's own data: no message goes to an app that may hang.
        let mut title = [0u16; 512];
        let length = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
        let class = class_of(hwnd);
        if SYSTEMS.contains(&class.as_str()) {
            continue;
        }
        let owner = unsafe { GetWindow(hwnd, GW_OWNER) }
            .ok()
            .filter(|owner| !owner.is_invalid());
        let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        let seen = super::picture::visible_rect(hwnd).unwrap_or(rect);
        let margin = [
            (seen.left - rect.left) + (rect.right - seen.right),
            (seen.top - rect.top) + (rect.bottom - seen.bottom),
        ];
        let rect = seen;
        found.push(Found {
            hwnd,
            pid,
            thread,
            title: String::from_utf16_lossy(&title[..length]),
            class,
            rect,
            margin,
            owner,
            tool: style & WS_EX_TOOLWINDOW.0 != 0,
            behind: found.len(),
        });
    }
    found
}

/// Where the child windows of `hwnd` that can be seen are on the desktop.
pub fn children(hwnd: HWND) -> Vec<RECT> {
    unsafe extern "system" fn add(hwnd: HWND, list: LPARAM) -> BOOL {
        let mut rect = RECT::default();
        unsafe {
            if IsWindowVisible(hwnd).as_bool() && GetWindowRect(hwnd, &mut rect).is_ok() {
                (*(list.0 as *mut Vec<RECT>)).push(rect);
            }
        }
        true.into()
    }
    let mut list: Vec<RECT> = Vec::new();
    let _ = unsafe {
        EnumChildWindows(
            Some(hwnd),
            Some(add),
            LPARAM(&mut list as *mut Vec<RECT> as isize),
        )
    };
    list
}

/// Ends the app at once if one of its processes ever has a window on the
/// user's desktop, if the user's desktop is no longer as it was before the
/// app started, or if it cannot be read any more. Reads who owns each window
/// there, its class and whether it stays on top, and one system setting.
/// Writes nothing.
///
/// Its thread attaches itself to the user's desktop, whatever desktop this
/// process was started on: only there does Windows answer for the user's
/// windows. It never calls into an app.
pub struct Guard {
    job: HANDLE,
    stop: Arc<AtomicBool>,
    escaped: Arc<AtomicBool>,
    /// How many times it has looked and found all as it was.
    looks: Arc<AtomicUsize>,
    harm: Arc<Mutex<Harm>>,
    thread: Option<JoinHandle<()>>,
}

/// Between two looks at the user's desktop.
const EVERY: Duration = Duration::from_millis(25);

fn lock(harm: &Mutex<Harm>) -> std::sync::MutexGuard<'_, Harm> {
    harm.lock().unwrap_or_else(|error| error.into_inner())
}

impl Guard {
    /// `job` must stay open until the guard is dropped. `before` is the
    /// user's desktop before the app started. An error when the user's
    /// desktop cannot be watched: then no app may run.
    pub fn start(job: HANDLE, before: State, harm: Arc<Mutex<Harm>>) -> winstage::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let escaped = Arc::new(AtomicBool::new(false));
        let looks = Arc::new(AtomicUsize::new(0));
        let (stopped, flag) = (stop.clone(), escaped.clone());
        let (count, found) = (looks.clone(), harm.clone());
        let (ready, started) = channel::<std::result::Result<(), String>>();
        // Handles are plain numbers that any thread may use.
        let raw = job.0 as isize;
        let thread = std::thread::spawn(move || {
            let job = HANDLE(raw as *mut _);
            let users = match watch::attach_to_users_desktop() {
                Ok(users) => users,
                Err(cause) => {
                    let _ = ready.send(Err(cause.to_string()));
                    return;
                }
            };
            // The first look must work before any step is done.
            if let Err(cause) = State::read_on(users.0) {
                let _ = ready.send(Err(cause.to_string()));
                return;
            }
            let _ = ready.send(Ok(()));
            let mut known = Known::new(before);
            loop {
                // Read first: the look after the app has ended is the last one.
                let ending = stopped.load(Ordering::SeqCst);
                if !ending && on_desktop(users.0, &pids(job)) {
                    let _ = unsafe { TerminateJobObject(job, 1) };
                    let mut harm = lock(&found);
                    harm.after = harm.step.clone();
                    harm.escaped = true;
                    flag.store(true, Ordering::SeqCst);
                    return;
                }
                let after = |harm: &Harm| {
                    if ending {
                        "the app was ended".into()
                    } else {
                        harm.step.clone()
                    }
                };
                match State::read_on(users.0) {
                    Ok(now) => {
                        let changes = known.look(&now, Instant::now());
                        if !changes.is_empty() {
                            let _ = unsafe { TerminateJobObject(job, 1) };
                            let mut harm = lock(&found);
                            harm.after = after(&harm);
                            harm.changes = changes;
                            return;
                        }
                    }
                    Err(cause) => {
                        let _ = unsafe { TerminateJobObject(job, 1) };
                        let mut harm = lock(&found);
                        harm.after = after(&harm);
                        harm.blind = Some(cause.to_string());
                        return;
                    }
                }
                count.fetch_add(1, Ordering::SeqCst);
                if ending {
                    lock(&found).windows = Some(known.state.windows);
                    return;
                }
                std::thread::sleep(EVERY);
            }
        });
        match started.recv() {
            Ok(Ok(())) => {}
            Ok(Err(cause)) => return Err(cause.into()),
            Err(_) => return Err("winstage could not start the watch of your desktop".into()),
        }
        Ok(Self {
            job,
            stop,
            escaped,
            looks,
            harm,
            thread: Some(thread),
        })
    }

    fn escaped(&self) -> bool {
        self.escaped.load(Ordering::SeqCst)
    }

    /// Why the app was ended, if the guard ended it.
    pub fn ending(&self) -> Option<Ending> {
        lock(&self.harm).tell()
    }

    /// Returns after a whole look that began after this call, so that a
    /// change is found before the next step and not blamed on it.
    ///
    /// When no such look comes in time, the watch counts as lost: the app is
    /// ended, and [`Guard::ending`] says so. Never a silent pass.
    pub fn look_now(&self) {
        let start = Instant::now();
        let from = self.looks.load(Ordering::SeqCst);
        let ended = |guard: &Self| {
            guard
                .thread
                .as_ref()
                .is_none_or(|thread| thread.is_finished())
        };
        while self.looks.load(Ordering::SeqCst) < from + 2 {
            if ended(self) || start.elapsed() > Duration::from_secs(2) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if self.looks.load(Ordering::SeqCst) >= from + 2 || self.escaped() {
            return;
        }
        let mut harm = lock(&self.harm);
        if harm.changes.is_empty() && harm.blind.is_none() {
            let _ = unsafe { TerminateJobObject(self.job, 1) };
            harm.after = harm.step.clone();
            harm.blind =
                Some("winstage could not look at your desktop in time to watch it".to_string());
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // The thread looks once more before it ends.
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Whether any of these processes owns a window on `desktop`.
pub fn on_desktop(desktop: HDESK, pids: &[u32]) -> bool {
    !pids.is_empty()
        && all(desktop)
            .into_iter()
            .any(|hwnd| pids.contains(&owner_of(hwnd).0))
}
