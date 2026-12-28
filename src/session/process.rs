//! Starts a host process on a hidden desktop of its own, and reaches it.

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    time::{Duration, Instant},
};

use windows::{
    Win32::{Foundation::CloseHandle, System::Threading::*},
    core::{PCWSTR, PWSTR},
};
use winstage::{
    Result,
    hidden_desktop::{command_line, environment},
};

use super::{
    desktop::HostDesktop,
    host::{NOT_HIDDEN, TAKEN},
    pipe,
};

pub struct Host {
    process: PROCESS_INFORMATION,
    /// Kept open until the host has answered, and has a hold of it by itself.
    _desktop: HostDesktop,
}

impl Host {
    /// Runs this file again, with these arguments. The host must not take over
    /// this command's output: whoever reads that would wait for as long as the
    /// host is there. `std::process::Command` cannot promise it, because it
    /// hands on every handle that can be inherited.
    ///
    /// Some tools end everything a command started when it is over. One that
    /// `outlives` the command leaves their job, if the job allows it.
    ///
    /// The host has this process's variables and `env`, and so has the app.
    pub fn start(args: &[&OsStr], env: &[(OsString, OsString)], outlives: bool) -> Result<Self> {
        let names: Vec<_> = env.iter().map(|(name, _)| name.to_string_lossy()).collect();
        let names = OsString::from(names.join("="));
        let mut env: Vec<_> = env
            .iter()
            .map(|(name, value)| (name.as_os_str(), Some(value.as_os_str())))
            .collect();
        env.push((OsStr::new(GIVEN), Some(&names)));
        let env = environment(&env)?;
        let mut line = command_line(&std::env::current_exe()?, args)?;
        // Never on the user's: without one of its own, nothing is started.
        let mut desktop = HostDesktop::new()?;
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.name.as_mut_ptr()),
            dwFlags: STARTF_FORCEOFFFEEDBACK,
            ..Default::default()
        };
        let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT;
        let mut process = PROCESS_INFORMATION::default();
        let mut start = |flags| unsafe {
            CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                flags,
                Some(env.as_ptr().cast()),
                PCWSTR::null(),
                &startup,
                &mut process,
            )
        };
        // The flag fails in a job that does not allow it.
        if !outlives || start(flags | CREATE_BREAKAWAY_FROM_JOB).is_err() {
            start(flags)?;
        }
        Ok(Self {
            process,
            _desktop: desktop,
        })
    }

    /// Opens the pipe that the host makes before anything else. `None` if the
    /// host found the name taken.
    pub fn connect(&self, name: &str) -> Result<Option<File>> {
        let start = Instant::now();
        loop {
            if let Some(pipe) = pipe::open(name, Duration::from_secs(10))? {
                if pipe::server(&pipe)? == self.process.dwProcessId {
                    return Ok(Some(pipe));
                }
                // Another host has the name, so this one is about to end.
                self.wait(Duration::from_secs(10));
            }
            match self.exit_code() {
                Some(code) if code == u32::from(TAKEN) => return Ok(None),
                Some(code) if code == u32::from(NOT_HIDDEN) => {
                    return Err(
                        "winstage's host process did not start on a hidden desktop, so nothing was started"
                            .into(),
                    );
                }
                Some(code) => {
                    return Err(format!(
                        "winstage's host process ended at once, with exit code {}",
                        crate::cli::exit_code(code)
                    )
                    .into());
                }
                None if start.elapsed() > Duration::from_secs(10) => {
                    return Err("winstage's host process does not answer".into());
                }
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    /// Whether it has ended within this time.
    pub fn wait(&self, limit: Duration) -> bool {
        unsafe { WaitForSingleObject(self.process.hProcess, limit.as_millis() as u32).0 == 0 }
    }

    /// Ends the host, and with it the app: that is in a job that the host holds.
    pub fn kill(&self) {
        let _ = unsafe { TerminateProcess(self.process.hProcess, 1) };
        self.wait(Duration::from_secs(5));
    }

    fn exit_code(&self) -> Option<u32> {
        let mut code = 0;
        if self.wait(Duration::ZERO) {
            unsafe { GetExitCodeProcess(self.process.hProcess, &mut code).ok()? };
            return Some(code);
        }
        None
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.process.hProcess);
            let _ = CloseHandle(self.process.hThread);
        }
    }
}

/// Tells the host which variables of the app the person has set: the names,
/// with a `=` between them, which no name can have.
pub const GIVEN: &str = "WINSTAGE_GIVEN";
