//! The desktops around a session, apart from the app's own: one for the host
//! process, and the user's, which is only looked at.

use std::ffi::OsStr;

use windows::{
    Win32::{
        Foundation::GENERIC_ALL,
        System::{Com::CoCreateGuid, StationsAndDesktops::*},
    },
    core::PCWSTR,
};
use winstage::{Result, hidden_desktop::require_probe_desktop};

use crate::outside::watch::{self, Harm, State};

/// A desktop that is never shown, for the host. Any thread that Windows starts
/// in the host for its own purposes begins there.
pub struct HostDesktop {
    handle: HDESK,
    /// Ends with a NUL, as Windows wants it.
    pub name: Vec<u16>,
}

impl HostDesktop {
    pub fn new() -> Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        let name = format!("winstage-host-{:?}", unsafe { CoCreateGuid()? });
        let name: Vec<u16> = OsStr::new(&name).encode_wide().chain([0]).collect();
        let handle = unsafe {
            CreateDesktopW(
                PCWSTR(name.as_ptr()),
                PCWSTR::null(),
                None,
                DESKTOP_CONTROL_FLAGS(0),
                GENERIC_ALL.0,
                None,
            )
        };
        let handle = handle.map_err(|cause| {
            format!(
                "cannot make a hidden desktop for the host process, so nothing was started: {cause}"
            )
        })?;
        Ok(Self { handle, name })
    }
}

impl Drop for HostDesktop {
    fn drop(&mut self) {
        let _ = unsafe { CloseDesktop(self.handle) };
    }
}

/// For the host, before it does anything else: fails unless it is on a hidden
/// desktop. The desktop lasts as long as a process has a thread on it, so it
/// outlives the command that made it.
pub fn require_hidden() -> Result<()> {
    require_probe_desktop().map_err(|_| {
        "winstage's host process is not on a hidden desktop, so it starts nothing".into()
    })
}

/// The user's desktop before an app starts: for the guard, and to compare with
/// once the app has ended.
///
/// A test can have a run that finds a change where there is none, since it must
/// not make one: `WINSTAGE_TEST_HARM=guard` lets the guard find it at once, and
/// `=end` only the look at the end. Only in debug builds, and it can only add
/// an alarm.
pub fn before() -> Result<(State, State)> {
    let state = State::read()?;
    let (mut guard, mut end) = (state.clone(), state);
    if cfg!(debug_assertions)
        && let Some(finder) = std::env::var_os("WINSTAGE_TEST_HARM")
    {
        end.lock_timeout ^= 1;
        if finder == "guard" {
            guard.lock_timeout ^= 1;
        }
    }
    Ok((guard, end))
}

/// What an app changed there by the time it had ended, for the person.
pub fn harm_since(before: &State) -> Option<String> {
    let changes = match State::read() {
        Ok(now) => watch::changes(before, &now),
        // Not knowing is not the same as fine.
        Err(cause) => return Some(format!("After the app was ended: {cause}")),
    };
    let harm = Harm {
        changes,
        after: "the app was ended".into(),
        ..Default::default()
    };
    harm.message()
}
