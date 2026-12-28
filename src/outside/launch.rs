//! Starting an app out of sight and keeping it there: a desktop of its own
//! and a job that ends with us.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::*,
        System::{Com::CoCreateGuid, JobObjects::*, StationsAndDesktops::*, Threading::*},
    },
    core::{PCWSTR, PWSTR},
};
use winstage::Result;

use super::{error, kinds};

/// The prefix `winstage::hidden_desktop::require_probe_desktop` looks for.
const PREFIX: &str = "winstage-";

/// What to start. Set the fields you need after [`Default::default`].
#[derive(Default)]
pub struct Start<'a> {
    /// Changes to the caller's environment. `None` removes a variable.
    pub env: &'a [(&'a OsStr, Option<&'a OsStr>)],
    /// The caller's working directory when absent.
    pub dir: Option<&'a Path>,
}

/// A started app with its desktop and its job. Dropping it ends every process
/// of the app and removes the desktop.
pub struct App {
    // Dropped in this order: the processes go first, the desktop last.
    job: Handle,
    process: Handle,
    desktop: Desktop,
    pub pid: u32,
    /// What was done to the command line or the environment, to tell the caller.
    pub notes: Vec<String>,
    /// A throwaway profile folder, removed at the end.
    profile: Option<PathBuf>,
}

impl App {
    /// Start `exe`, which must be an absolute path, on a new desktop that is
    /// never shown. Refuses an app that would open on the user's desktop.
    pub fn start(exe: &Path, args: &[OsString], start: &Start) -> Result<Self> {
        if !exe.is_absolute() {
            return Err(error("the path of the app must be absolute"));
        }
        if let Some(reason) = kinds::refusal(exe) {
            return Err(error(reason));
        }
        let adapted = kinds::adapt(exe, args);
        let mut env: Vec<(&OsStr, Option<&OsStr>)> = start.env.to_vec();
        for (name, value) in &adapted.env {
            if !env.iter().any(|(given, _)| given == name) {
                env.push((name, value.as_deref()));
            }
        }

        let application = wide(exe.as_os_str())?;
        let mut command = Vec::new();
        quote(&mut command, exe.as_os_str())?;
        for arg in adapted.args.iter().chain(args) {
            command.push(b' '.into());
            quote(&mut command, arg)?;
        }
        command.push(0);
        let environment = environment(&env)?;
        let dir = start.dir.map(|dir| wide(dir.as_os_str())).transpose()?;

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
        let job = new_job(adapted.sandboxed)?;

        // The process starts inside the job, so it cannot outlive us.
        let jobs = [job.0];
        let mut attributes = Attributes::new(1)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                lpDesktop: PWSTR(desktop_name.as_mut_ptr()),
                // The busy pointer would show on the user's desktop.
                dwFlags: STARTF_FORCEOFFFEEDBACK,
                ..Default::default()
            },
            lpAttributeList: attributes.list(),
        };
        let mut child = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(
                PCWSTR(application.as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                Some(environment.as_ptr().cast()),
                dir.as_ref()
                    .map_or(PCWSTR::null(), |dir| PCWSTR(dir.as_ptr())),
                &startup.StartupInfo,
                &mut child,
            )
            .map_err(|cause| error(format!("cannot start {}: {cause}", exe.display())))?;
        }
        drop(Handle(child.hThread));
        Ok(Self {
            job,
            process: Handle(child.hProcess),
            desktop,
            pid: child.dwProcessId,
            notes: adapted.notes,
            profile: adapted.profile,
        })
    }

    pub fn job(&self) -> HANDLE {
        self.job.0
    }

    pub fn process(&self) -> HANDLE {
        self.process.0
    }

    pub fn desktop(&self) -> HDESK {
        self.desktop.0
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            let _ = TerminateJobObject(self.job.0, 1);
        }
        let start = Instant::now();
        while !pids(self.job.0).is_empty() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(profile) = self.profile.take() {
            // The browser's processes let go of their files a moment after they end.
            for _ in 0..20 {
                if std::fs::remove_dir_all(&profile).is_ok() || !profile.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// A job that ends its processes with us, and keeps them from what they share
/// with the user's desktop although their windows are apart.
///
/// A browser gets no such limits: it puts its page processes into jobs of its
/// own with limits of their own, and with any limit set here they crash.
fn new_job(sandboxed: bool) -> Result<Handle> {
    let job = Handle(unsafe { CreateJobObjectW(None, PCWSTR::null())? });
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // The second flag makes a crash end the process instead of opening an error box.
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    // No switching of desktops, no change to the display or to system
    // settings, no log-off, and the user's clipboard stays as it is.
    let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: if sandboxed {
            JOB_OBJECT_UILIMIT_NONE
        } else {
            JOB_OBJECT_UILIMIT_DESKTOP
                | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                | JOB_OBJECT_UILIMIT_EXITWINDOWS
                | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                | JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
        },
    };
    unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        )?;
        SetInformationJobObject(
            job.0,
            JobObjectBasicUIRestrictions,
            (&ui as *const JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
            size_of_val(&ui) as u32,
        )?;
    }
    Ok(job)
}

/// The processes in a job now. Empty when it cannot be read.
pub fn pids(job: HANDLE) -> Vec<u32> {
    // The header, then one pointer-sized ID for each process.
    const ROOM: usize = 1024;
    let mut list = vec![0usize; 2 + ROOM];
    let read = unsafe {
        QueryInformationJobObject(
            Some(job),
            JobObjectBasicProcessIdList,
            list.as_mut_ptr().cast(),
            size_of_val(list.as_slice()) as u32,
            None,
        )
    };
    // More processes than fit is still an answer for those that fit.
    if read.is_err() && unsafe { GetLastError() } != ERROR_MORE_DATA {
        return Vec::new();
    }
    let header = list[0].to_ne_bytes();
    let listed = u32::from_ne_bytes([header[4], header[5], header[6], header[7]]) as usize;
    list[1..]
        .iter()
        .take(listed.min(ROOM))
        .map(|&pid| pid as u32)
        .collect()
}

/// The exit code of a process that has ended.
pub fn exit_code(process: HANDLE) -> Option<u32> {
    if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 {
        return None;
    }
    let mut code = 0;
    unsafe { GetExitCodeProcess(process, &mut code) }.ok()?;
    Some(code)
}

pub fn wide(value: &OsStr) -> Result<Vec<u16>> {
    let mut units: Vec<_> = value.encode_wide().collect();
    if units.contains(&0) {
        return Err(error("Windows strings cannot contain a NUL"));
    }
    units.push(0);
    Ok(units)
}

fn quote(command: &mut Vec<u16>, value: &OsStr) -> Result<()> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    command.push(QUOTE);
    let mut slashes = 0;
    for unit in value.encode_wide() {
        match unit {
            0 => return Err(error("command arguments cannot contain a NUL")),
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
fn environment(changes: &[(&OsStr, Option<&OsStr>)]) -> Result<Vec<u16>> {
    // Windows ignores case in names and expects them sorted that way.
    let mut variables: BTreeMap<OsString, (OsString, OsString)> = std::env::vars_os()
        .map(|(name, value)| (name.to_ascii_uppercase(), (name, value)))
        .collect();
    for &(name, value) in changes {
        if name.is_empty() || name.encode_wide().any(|unit| unit == u16::from(b'=')) {
            return Err(error(format!("{name:?} is not a variable name")));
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

pub struct Handle(pub HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub struct Desktop(pub HDESK);

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = unsafe { CloseDesktop(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_spaces_quotes_and_trailing_slashes() {
        let mut command = Vec::new();
        quote(&mut command, OsStr::new(r#"a "b" c\"#)).unwrap();
        assert_eq!(String::from_utf16(&command).unwrap(), r#""a \"b\" c\\""#);
    }
}
