//! What on the user's desktop must be the same after a run as before it.
//!
//! An app that is out of sight still shares some things with the desktop the
//! person works on: how long Windows keeps other windows from coming to the
//! front, and which windows stay on top of all others. Both were once found
//! changed after runs of winstage. So they are read before the app starts,
//! and compared while it runs and after it has ended.
//!
//! Only read, never written: a change is reported, and the run ends. It is
//! not changed back, since another program or the person may have made it.
//!
//! A read that fails is an error and never an empty state: without a watch
//! no app is started, and a run whose watch fails is ended.
//!
//! Windows answers for the user's windows only to a thread on the user's
//! desktop. This process may have been started on a hidden one, so every
//! thread that reads here attaches itself to `Default` first.

use std::{
    collections::BTreeMap,
    ffi::c_void,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{GetLastError, SetLastError, WIN32_ERROR},
        System::{
            StationsAndDesktops::{
                DESKTOP_CONTROL_FLAGS, DESKTOP_ENUMERATE, DESKTOP_READOBJECTS, GetThreadDesktop,
                HDESK, OpenDesktopW, SetThreadDesktop,
            },
            Threading::GetCurrentThreadId,
        },
        UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongW, IsWindowVisible, SPI_GETFOREGROUNDLOCKTIMEOUT,
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW, WS_EX_TOPMOST,
        },
    },
    core::w,
};
use winstage::Result;

use super::{desktop, desktop_name, error, launch::Desktop};

/// A top-level window of the user's desktop. No title and no content: only
/// what tells it apart from another window with the same handle later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub class: String,
    pub pid: u32,
    /// Stays on top of all other windows.
    pub topmost: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// For how many milliseconds after input Windows keeps other programs
    /// from bringing a window to the front.
    pub lock_timeout: u32,
    /// The windows of the user's desktop that can be seen, by handle.
    pub windows: BTreeMap<isize, Seen>,
}

/// Puts the calling thread on the user's desktop, where it may only read,
/// and gives the desktop. The thread must have no window, and must not be
/// one that calls into an app.
pub fn attach_to_users_desktop() -> Result<Desktop> {
    let cannot = |what: &str, cause: windows::core::Error| {
        error(format!(
            "winstage could not {what} your desktop to watch it ({})",
            cause.message()
        ))
    };
    let users = Desktop(
        unsafe {
            OpenDesktopW(
                w!("Default"),
                DESKTOP_CONTROL_FLAGS(0),
                false,
                DESKTOP_READOBJECTS.0 | DESKTOP_ENUMERATE.0,
            )
        }
        .map_err(|cause| cannot("open", cause))?,
    );
    let own = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.ok();
    let there = own.is_some_and(|own| desktop_name(own).as_deref() == Some("Default"));
    if !there {
        unsafe { SetThreadDesktop(users.0) }.map_err(|cause| cannot("attach to", cause))?;
    }
    Ok(users)
}

impl State {
    /// As it is now, read on a thread of its own that attaches to the user's
    /// desktop. An error when any part of it cannot be read.
    pub fn read() -> Result<Self> {
        std::thread::spawn(|| Self::read_on(attach_to_users_desktop()?.0))
            .join()
            .unwrap_or_else(|_| Err(error("winstage could not read your desktop to watch it")))
    }

    /// The calling thread must be on `users`: see [`attach_to_users_desktop`].
    pub fn read_on(users: HDESK) -> Result<Self> {
        let mut windows = BTreeMap::new();
        for hwnd in desktop::all(users) {
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                continue;
            }
            // Zero is a style too. Only the error tells a failed read apart.
            unsafe { SetLastError(WIN32_ERROR(0)) };
            let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if style == 0 && unsafe { GetLastError() }.0 != 0 {
                // Closed in this moment, or not ours to read.
                continue;
            }
            let (pid, _) = desktop::owner_of(hwnd);
            windows.insert(
                hwnd.0 as isize,
                Seen {
                    class: desktop::class_of(hwnd),
                    pid,
                    topmost: style & WS_EX_TOPMOST.0 != 0,
                },
            );
        }
        // A desktop in use always has windows: the taskbar, the background.
        if windows.is_empty() {
            return Err(error(
                "winstage could not read the windows of your desktop to watch them",
            ));
        }
        let mut lock_timeout = 0u32;
        unsafe {
            SystemParametersInfoW(
                SPI_GETFOREGROUNDLOCKTIMEOUT,
                0,
                Some((&mut lock_timeout as *mut u32).cast::<c_void>()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .map_err(|cause| {
            error(format!(
                "winstage could not read the foreground lock timeout to watch it ({})",
                cause.message()
            ))
        })?;
        Ok(Self {
            lock_timeout,
            windows,
        })
    }
}

/// How long a window must have looked the same before it counts as known. One
/// that is just opening may still be on its way to the top.
const YOUNG: Duration = Duration::from_secs(1);

/// The user's desktop as it should be: as it was at the start, and each window
/// that the person has opened since as it was when it had come to rest.
pub struct Known {
    pub state: State,
    /// New windows, and since when each has looked like this.
    young: BTreeMap<isize, (Seen, Instant)>,
}

impl Known {
    pub fn new(state: State) -> Self {
        Self {
            state,
            young: BTreeMap::new(),
        }
    }

    /// Compares, and then takes in what is new.
    pub fn look(&mut self, now: &State, at: Instant) -> Vec<String> {
        let changes = changes(&self.state, now);
        let is_known = |handle: &isize, seen: &Seen| {
            let known = self.state.windows.get(handle);
            known.is_some_and(|known| known.class == seen.class && known.pid == seen.pid)
        };
        let new: Vec<_> = now
            .windows
            .iter()
            .filter(|(handle, seen)| !is_known(handle, seen))
            .collect();
        self.young
            .retain(|handle, _| new.iter().any(|(new, _)| *new == handle));
        for (&handle, seen) in new {
            let young = self.young.entry(handle);
            let (then, since) = young.or_insert_with(|| (seen.clone(), at));
            if then != seen {
                (*then, *since) = (seen.clone(), at);
            } else if at.duration_since(*since) >= YOUNG {
                self.state.windows.insert(handle, seen.clone());
                self.young.remove(&handle);
            }
        }
        changes
    }
}

/// What differs between two states, one sentence for each difference.
///
/// A window that opened or closed in between is the person's business and
/// is not listed. A handle that now belongs to another window is a new
/// window.
pub fn changes(before: &State, now: &State) -> Vec<String> {
    let mut changes = Vec::new();
    let (before_ms, now_ms) = (before.lock_timeout, now.lock_timeout);
    if before_ms != now_ms {
        changes.push(format!(
            "the time for which Windows keeps new windows from coming to the front \
             (foreground lock timeout) went from {before_ms} ms to {now_ms} ms"
        ));
    }
    for (handle, then) in &before.windows {
        let Some(seen) = now.windows.get(handle) else {
            continue;
        };
        if seen.class != then.class || seen.pid != then.pid || seen.topmost == then.topmost {
            continue;
        }
        changes.push(format!(
            "the window {handle:#x} of process {} (class {}) {}",
            seen.pid,
            seen.class,
            if seen.topmost {
                "now stays on top of all other windows"
            } else {
                "no longer stays on top of all other windows"
            }
        ));
    }
    changes
}

/// Why the guard ended a run. Every call into the app fails with one of
/// these from then on: find it in the error with `downcast_ref::<Ending>()`.
/// `after` is the step that was the last one when it was noticed, as the
/// caller named it, or empty before the first step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    /// A process of the app had a window on the user's desktop.
    Escaped { after: String },
    /// The user's desktop is no longer as it was before the app started.
    /// One sentence for each difference.
    Changed { changes: Vec<String>, after: String },
    /// The user's desktop could not be watched any more. Nothing is known
    /// to have changed.
    Unwatched { reason: String, after: String },
}

impl Ending {
    /// The step that was the last one when it was noticed.
    pub fn after(&self) -> &str {
        match self {
            Self::Escaped { after }
            | Self::Changed { after, .. }
            | Self::Unwatched { after, .. } => after,
        }
    }
}

impl std::fmt::Display for Ending {
    /// For the person at the PC.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let when = match self.after() {
            "" => "before the first step".to_string(),
            after => format!("after {after}"),
        };
        match self {
            Self::Escaped { .. } => write!(
                f,
                "The app opened a window on your desktop, noticed {when}, so winstage ended \
                 it at once. It cannot be checked out of sight"
            ),
            Self::Changed { changes, .. } => write!(
                f,
                "Something on your desktop changed while the app ran, noticed {when}: {}. \
                 winstage ended the app and changed nothing back, since another program or \
                 you may have done it",
                changes.join("; ")
            ),
            Self::Unwatched { reason, .. } => write!(
                f,
                "{reason}, noticed {when}. winstage ended the app, since it runs no app that \
                 it cannot watch. Nothing is known to have changed on your desktop"
            ),
        }
    }
}

impl std::error::Error for Ending {}

/// What the guard found, and when. Shared by the guard, the one who does
/// the steps, and the caller.
#[derive(Default)]
pub struct Harm {
    /// A process of the app had a window on the user's desktop.
    pub escaped: bool,
    pub changes: Vec<String>,
    /// Why the user's desktop could not be watched any more.
    pub blind: Option<String>,
    /// The step that was the last one when it was found.
    pub after: String,
    /// The last step so far. Kept up to date by the one who does the steps.
    pub step: String,
    /// Already told to the caller.
    pub told: bool,
    /// The windows that the guard knew when it ended.
    pub windows: Option<BTreeMap<isize, Seen>>,
}

impl Harm {
    /// `None` while the run goes on. A change that was seen comes before a
    /// watch that was lost.
    pub fn ending(&self) -> Option<Ending> {
        let after = self.after.clone();
        if !self.changes.is_empty() {
            let changes = self.changes.clone();
            return Some(Ending::Changed { changes, after });
        }
        if self.escaped {
            return Some(Ending::Escaped { after });
        }
        let reason = self.blind.clone()?;
        Some(Ending::Unwatched { reason, after })
    }

    /// The ending in words, for the person at the PC.
    pub fn message(&self) -> Option<String> {
        self.ending().map(|ending| ending.to_string())
    }

    /// The ending, and from now on it counts as told.
    pub fn tell(&mut self) -> Option<Ending> {
        let ending = self.ending();
        self.told |= ending.is_some();
        ending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(class: &str, pid: u32, topmost: bool) -> Seen {
        Seen {
            class: class.into(),
            pid,
            topmost,
        }
    }

    fn state(lock_timeout: u32, windows: &[(isize, Seen)]) -> State {
        State {
            lock_timeout,
            windows: windows.iter().cloned().collect(),
        }
    }

    #[test]
    fn the_same_state_has_no_changes() {
        let before = state(
            200_000,
            &[(1, window("A", 10, false)), (2, window("B", 11, true))],
        );
        assert_eq!(changes(&before, &before.clone()), Vec::<String>::new());
    }

    #[test]
    fn a_changed_lock_timeout_is_told_with_both_values() {
        let before = state(200_000, &[]);
        let now = state(2_147_483_647, &[]);
        let told = changes(&before, &now);
        assert_eq!(told.len(), 1);
        assert!(
            told[0].contains("from 200000 ms to 2147483647 ms"),
            "{told:?}"
        );
    }

    #[test]
    fn a_window_that_came_on_top_or_left_it_is_named() {
        let before = state(
            0,
            &[
                (0x1a2b, window("Chrome_WidgetWin_1", 77, false)),
                (3, window("B", 5, true)),
            ],
        );
        let now = state(
            0,
            &[
                (0x1a2b, window("Chrome_WidgetWin_1", 77, true)),
                (3, window("B", 5, false)),
            ],
        );
        let told = changes(&before, &now);
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told.iter().any(|change| change.contains("0x1a2b")
            && change.contains("process 77")
            && change.contains("Chrome_WidgetWin_1")
            && change.contains("now stays on top")));
        assert!(
            told.iter()
                .any(|change| change.contains("no longer stays on top"))
        );
    }

    #[test]
    fn windows_that_opened_closed_or_took_over_a_handle_are_not_changes() {
        let before = state(
            0,
            &[(1, window("A", 10, false)), (2, window("B", 11, false))],
        );
        let now = state(
            0,
            &[
                // 1 has closed. 2 is another window now. 3 is new.
                (2, window("Other", 11, true)),
                (3, window("C", 12, true)),
            ],
        );
        assert!(changes(&before, &now).is_empty());
        // The same class in another process is another window too.
        let other = state(0, &[(2, window("B", 99, true))]);
        assert!(changes(&before, &other).is_empty());
    }

    #[test]
    fn a_window_that_opens_during_the_run_is_watched_too() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let old = window("A", 10, false);
        let with = |new: Seen| state(0, &[(1, old.clone()), (2, new)]);
        let mut known = Known::new(state(0, &[(1, old.clone())]));
        // On its way to the top while it opens: the person's business.
        assert!(known.look(&with(window("B", 11, false)), start).is_empty());
        let on_top = with(window("B", 11, true));
        for ms in [100, 600, 1200] {
            assert!(known.look(&on_top, after(ms)).is_empty());
        }
        let left = known.look(&with(window("B", 11, false)), after(1300));
        assert!(left.len() == 1 && left[0].contains("no longer stays on top"));
        // The look after the app has ended compares with the same windows.
        assert_eq!(known.state.windows.len(), 2);
        // Another window with the same handle is a new one.
        let other = with(window("C", 12, false));
        for ms in [2000, 3000] {
            assert!(known.look(&other, after(ms)).is_empty());
        }
        assert_eq!(
            known.look(&with(window("C", 12, true)), after(3100)).len(),
            1
        );
    }

    #[test]
    fn the_message_says_what_changed_and_after_which_step() {
        let mut harm = Harm::default();
        assert_eq!(harm.message(), None);
        harm.changes = vec!["one".into(), "two".into()];
        assert!(
            harm.ending()
                .map(|ending| ending.to_string())
                .unwrap()
                .contains("before the first step: one; two.")
        );
        harm.after = "step 3 (click:ok)".into();
        let message = harm.message().unwrap();
        assert!(
            message.contains("after step 3 (click:ok): one; two."),
            "{message}"
        );
        assert!(message.contains("changed nothing back"));
    }

    #[test]
    fn the_endings_can_be_told_apart_without_reading_their_words() {
        let mut harm = Harm {
            step: "step 1 (click:ok)".into(),
            after: "step 1 (click:ok)".into(),
            ..Default::default()
        };
        assert_eq!(harm.tell(), None);
        assert!(!harm.told);
        harm.escaped = true;
        let ending = harm.tell().unwrap();
        assert!(matches!(ending, Ending::Escaped { .. }) && harm.told);
        assert_eq!(ending.after(), "step 1 (click:ok)");
        assert!(
            ending
                .to_string()
                .contains("opened a window on your desktop")
        );
        harm.escaped = false;
        harm.blind = Some("no look in time".into());
        assert!(matches!(harm.ending(), Some(Ending::Unwatched { .. })));
        harm.changes = vec!["one".into()];
        assert!(matches!(harm.ending(), Some(Ending::Changed { .. })));
        // As the error of a call, it is still that type.
        let error: Box<dyn std::error::Error + Send + Sync> = Box::new(harm.ending().unwrap());
        assert!(matches!(
            error.downcast_ref::<Ending>(),
            Some(Ending::Changed { changes, .. }) if changes == &["one".to_string()]
        ));
    }

    #[test]
    fn a_watch_that_went_blind_is_told_and_is_not_a_clean_run() {
        let mut harm = Harm {
            blind: Some("winstage could not read your desktop".into()),
            after: "step 2 (focus:input)".into(),
            ..Default::default()
        };
        let message = harm.message().unwrap();
        assert!(message.contains("could not read your desktop, noticed after step 2"));
        assert!(
            message.contains("Nothing is known to have changed"),
            "{message}"
        );
        // A change that was seen comes first.
        harm.changes = vec!["one".into()];
        assert!(
            harm.ending()
                .map(|ending| ending.to_string())
                .unwrap()
                .contains("changed while the app ran")
        );
    }
}
