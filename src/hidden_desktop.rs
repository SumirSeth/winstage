//! Start an app on a fresh Win32 desktop that is never shown.
//!
//! The app and everything it starts belong to one job. The job ends with the
//! [`Stage`], and also when the caller dies, so nothing stays behind.
//!
//! Only windows are separate. An app on a hidden desktop still runs as the
//! user and shares these with the real session:
//!
//! - Files, the user's profile and the registry. A test build that saves its
//!   settings changes the settings of the user's own copy, unless it is told to
//!   keep them elsewhere, for example through a variable in [`Options::env`].
//! - Named mutexes, pipes, events and shared memory. An app that allows one
//!   instance sees the user's running copy and may exit at once, or hand its
//!   command line to that copy.
//! - Global hotkeys, sound, the notification area and notifications. A test
//!   build should leave these alone. The clipboard is closed to the app.
//! - Services and anything opened through the shell. A web page, a folder or a
//!   COM server that Explorer starts opens on the user's desktop, and outside
//!   the job. A console program started by a windowed app gets a console of its
//!   own, which Windows Terminal may take over. Start it with `CREATE_NO_WINDOW`.
//!
//! `FindWindow` and `EnumWindows` see only the hidden desktop. Real input never
//! reaches it.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString, c_void},
    fs::File,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::Path,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::CoCreateGuid, JobObjects::*, StationsAndDesktops::*, Threading::*},
    },
    core::{Error, PCWSTR, PWSTR},
};

use crate::{Result, invalid};

const PREFIX: &str = "winstage-";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Exited(u32),
    TimedOut,
}

/// Set the fields you need after [`Default::default`].
#[derive(Clone, Copy, Default)]
#[non_exhaustive]
pub struct Options<'a> {
    /// For [`run_with`] only.
    pub timeout: Duration,
    /// Changes to the caller's environment. `None` removes a variable.
    pub env: &'a [(&'a OsStr, Option<&'a OsStr>)],
    /// The caller's working directory when absent.
    pub dir: Option<&'a Path>,
    /// Receives stdout and stderr in the order they were written. Discarded when absent.
    pub output: Option<&'a File>,
}

/// Run a known, cooperating executable on a fresh desktop until it exits or the
/// time is over. Descendants stay in the job and are ended then.
pub fn run_with(exe: &Path, args: &[&OsStr], options: &Options) -> Result<Outcome> {
    let stage = Stage::start(exe, args, options)?;
    let outcome = match stage.wait(options.timeout)? {
        Some(code) => Outcome::Exited(code),
        None => Outcome::TimedOut,
    };
    stage.end()?;
    Ok(outcome)
}

/// An app on a desktop of its own, which is never switched to. All of it ends
/// when this is dropped or this process dies.
pub struct Stage {
    // Dropped in this order: the job ends the app, then the desktop goes.
    process: Handle,
    job: Handle,
    desktop: Desktop,
}

// Kernel handles can be used from any thread.
unsafe impl Send for Stage {}
unsafe impl Sync for Stage {}

impl Stage {
    /// Start an executable, given by its absolute path.
    pub fn start(exe: &Path, args: &[&OsStr], options: &Options) -> Result<Self> {
        if !exe.is_absolute() {
            return Err(invalid("the executable path must be absolute"));
        }
        let application = wide(exe.as_os_str())?;
        let mut command = command_line(exe, args)?;
        let environment = environment(options.env)?;
        let dir = options.dir.map(|dir| wide(dir.as_os_str())).transpose()?;

        let input = File::open("NUL")?;
        let output = match options.output {
            Some(file) => file.try_clone()?,
            None => File::options().write(true).open("NUL")?,
        };
        let inherited = [
            HANDLE(input.as_raw_handle()),
            HANDLE(output.as_raw_handle()),
        ];
        for handle in inherited {
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)? };
        }

        let name = format!("{PREFIX}{:?}", unsafe { CoCreateGuid()? });
        let mut desktop_name = wide(OsStr::new(&name))?;
        let desktop = Desktop(unsafe {
            CreateDesktopW(
                PCWSTR(desktop_name.as_ptr()),
                PCWSTR::null(),
                None,
                DESKTOP_CONTROL_FLAGS(0),
                GENERIC_ALL.0,
                None,
            )?
        });

        let job = Handle(unsafe { CreateJobObjectW(None, PCWSTR::null())? });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // The second flag makes a crash end the process instead of opening an error box.
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )?;
        }

        // No change to the display or to system settings, no log-off, and the
        // user's clipboard stays as it is.
        let kept = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
                | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                | JOB_OBJECT_UILIMIT_EXITWINDOWS
                | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                | JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
        };
        unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectBasicUIRestrictions,
                (&kept as *const JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
                size_of_val(&kept) as u32,
            )?;
        }

        // The process starts inside the job, so it cannot outlive this one even if
        // this one dies right after CreateProcessW. Only the listed handles are inherited.
        let jobs = [job.0];
        let mut attributes = Attributes::new(2)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &inherited)?;
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                lpDesktop: PWSTR(desktop_name.as_mut_ptr()),
                // The busy pointer would show on the user's desktop.
                dwFlags: STARTF_USESTDHANDLES | STARTF_FORCEOFFFEEDBACK,
                hStdInput: inherited[0],
                hStdOutput: inherited[1],
                hStdError: inherited[1],
                ..Default::default()
            },
            lpAttributeList: attributes.list(),
        };
        let mut child = PROCESS_INFORMATION::default();
        unsafe {
            let _quiet = QuietErrors::new();
            CreateProcessW(
                PCWSTR(application.as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                true,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                Some(environment.as_ptr().cast()),
                dir.as_ref()
                    .map_or(PCWSTR::null(), |dir| PCWSTR(dir.as_ptr())),
                &startup.StartupInfo,
                &mut child,
            )?;
        }
        let process = Handle(child.hProcess);
        drop(Handle(child.hThread));
        drop((input, output));

        Ok(Self {
            process,
            job,
            desktop,
        })
    }

    /// The process this started. Others may have joined it on the desktop.
    pub fn process_id(&self) -> u32 {
        unsafe { GetProcessId(self.process.0) }
    }

    /// The handles of the job, the process and the desktop, for as long as this
    /// lives.
    pub fn handles(&self) -> [*mut c_void; 3] {
        [self.job.0.0, self.process.0.0, self.desktop.0.0]
    }

    /// Put the calling thread on the app's desktop, to see its windows. The
    /// thread must not have made any window or hook itself.
    pub fn enter(&self) -> Result<()> {
        unsafe { SetThreadDesktop(self.desktop.0)? };
        Ok(())
    }

    /// The exit code, once the process this started has ended.
    pub fn wait(&self, limit: Duration) -> Result<Option<u32>> {
        let start = Instant::now();
        loop {
            let left = limit.saturating_sub(start.elapsed());
            let ms = left.as_nanos().div_ceil(1_000_000);
            // The largest value would mean forever.
            let ms = ms.min(u128::from(INFINITE) - 1) as u32;
            match unsafe { WaitForSingleObject(self.process.0, ms) } {
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    unsafe { GetExitCodeProcess(self.process.0, &mut code)? };
                    return Ok(Some(code));
                }
                // Windows counts in ticks of its own, and may be a part of one early.
                WAIT_TIMEOUT if start.elapsed() < limit => {}
                WAIT_TIMEOUT => return Ok(None),
                _ => return Err(Error::from_thread().into()),
            }
        }
    }

    /// How many processes run on this stage.
    pub fn processes(&self) -> Result<u32> {
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(
                Some(self.job.0),
                JobObjectBasicAccountingInformation,
                (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of_val(&accounting) as u32,
                None,
            )?;
        }
        Ok(accounting.ActiveProcesses)
    }

    /// End every process and wait until they are gone.
    pub fn end(&self) -> Result<()> {
        unsafe { TerminateJobObject(self.job.0, 1)? };
        let start = Instant::now();
        let left = |start: Instant| Duration::from_secs(5).saturating_sub(start.elapsed());
        while self.wait(left(start))?.is_none() || self.processes()? > 0 {
            if left(start).is_zero() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the app's processes did not end",
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

/// Check the current thread's desktop before a fixture creates any window.
pub fn require_probe_desktop() -> Result<()> {
    let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId())? };
    let mut name = [0u16; 128];
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast::<c_void>()),
            size_of_val(&name) as u32,
            None,
        )?;
    }
    let end = name.iter().position(|&ch| ch == 0).unwrap_or(name.len());
    if String::from_utf16(&name[..end])?.starts_with(PREFIX) {
        Ok(())
    } else {
        Err(invalid("the test app must run on a winstage desktop"))
    }
}

fn wide(value: &OsStr) -> Result<Vec<u16>> {
    let mut units: Vec<_> = value.encode_wide().collect();
    if units.contains(&0) {
        return Err(invalid("Windows strings cannot contain a NUL"));
    }
    units.push(0);
    Ok(units)
}

/// The program and its arguments as one line that ends with a NUL.
pub fn command_line(exe: &Path, args: &[&OsStr]) -> Result<Vec<u16>> {
    let mut command = Vec::new();
    quote(&mut command, exe.as_os_str())?;
    for &arg in args {
        command.push(b' '.into());
        quote(&mut command, arg)?;
    }
    command.push(0);
    Ok(command)
}

fn quote(command: &mut Vec<u16>, value: &OsStr) -> Result<()> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    command.push(QUOTE);
    let mut slashes = 0;
    for unit in value.encode_wide() {
        match unit {
            0 => return Err(invalid("command arguments cannot contain a NUL")),
            SLASH => slashes += 1,
            _ => {
                // Backslashes are doubled only before a literal or closing quote.
                let count = if unit == QUOTE {
                    slashes * 2 + 1
                } else {
                    slashes
                };
                command.extend(std::iter::repeat_n(SLASH, count));
                command.push(unit);
                slashes = 0;
            }
        }
    }
    command.extend(std::iter::repeat_n(SLASH, slashes * 2));
    command.push(QUOTE);
    Ok(())
}

/// The caller's variables with `changes` applied, as a Win32 environment block.
pub fn environment(changes: &[(&OsStr, Option<&OsStr>)]) -> Result<Vec<u16>> {
    // Windows ignores case in names and expects them sorted that way.
    let mut variables: BTreeMap<OsString, (OsString, OsString)> = std::env::vars_os()
        .map(|(name, value)| (name.to_ascii_uppercase(), (name, value)))
        .collect();
    for &(name, value) in changes {
        if name.is_empty() || name.encode_wide().any(|unit| unit == u16::from(b'=')) {
            return Err(invalid(format!("{name:?} is not a variable name")));
        }
        match value {
            Some(value) => variables.insert(name.to_ascii_uppercase(), (name.into(), value.into())),
            None => variables.remove(&name.to_ascii_uppercase()),
        };
    }
    let mut block = Vec::new();
    for (name, value) in variables.values() {
        let mut variable = name.clone();
        variable.push("=");
        variable.push(value);
        block.extend(wide(&variable)?);
    }
    block.push(0);
    Ok(block)
}

// Kept out of the `windows` feature list, where they would pull in debugging APIs.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetErrorMode() -> u32;
    fn SetErrorMode(mode: u32) -> u32;
}
const SEM_FAILCRITICALERRORS: u32 = 1;

/// While this lives, a process that starts inherits an error mode in which a
/// missing DLL is an exit code, not a message box that waits for a click.
///
/// Windows has no documented way to set the mode for one new process, only for
/// the caller. So it is changed for the few milliseconds that starting takes.
/// The lock keeps launches on several threads from restoring each other's mode.
/// Code outside of this library that sets the mode at that very moment loses.
struct QuietErrors {
    before: u32,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl QuietErrors {
    fn new() -> Self {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let lock = LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let before = unsafe { GetErrorMode() };
        unsafe { SetErrorMode(before | SEM_FAILCRITICALERRORS) };
        Self {
            before,
            _lock: lock,
        }
    }
}

impl Drop for QuietErrors {
    fn drop(&mut self) {
        unsafe { SetErrorMode(self.before) };
    }
}

/// Process creation attributes. The values set must outlive the list.
struct Attributes<'a> {
    memory: Vec<usize>,
    values: std::marker::PhantomData<&'a [HANDLE]>,
}

impl<'a> Attributes<'a> {
    fn new(count: u32) -> Result<Self> {
        let mut bytes = 0;
        // The first call fails and gives the size.
        let _ = unsafe { InitializeProcThreadAttributeList(None, count, None, &mut bytes) };
        let mut memory = vec![0; bytes.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(memory.as_mut_ptr().cast());
        unsafe { InitializeProcThreadAttributeList(Some(list), count, None, &mut bytes)? };
        Ok(Self {
            memory,
            values: std::marker::PhantomData,
        })
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.memory.as_mut_ptr().cast())
    }

    fn set(&mut self, attribute: u32, handles: &'a [HANDLE]) -> Result<()> {
        unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                attribute as usize,
                Some(handles.as_ptr().cast()),
                size_of_val(handles),
                None,
                None,
            )?;
        }
        Ok(())
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct Desktop(HDESK);

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = unsafe { CloseDesktop(self.0) };
    }
}
