//! Named pipes that only this user can open.

use std::{
    fs::File,
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, RawHandle},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{Pipes::*, Threading::*},
    },
    core::{PCWSTR, PWSTR},
};
use winstage::Result;

const FOLDER: &str = r"\\.\pipe\";

/// One end of a pipe that waits for others to open it.
pub struct Listener {
    name: Vec<u16>,
    /// The next one to be opened. There always is one, so nobody finds none.
    next: Pipe,
    most: u32,
}

impl Listener {
    /// Fails with ERROR_ACCESS_DENIED if the name is taken. `most` is how many
    /// can have it open at once.
    pub fn new(name: &str, most: u32) -> Result<Self> {
        let name: Vec<u16> = format!("{FOLDER}{name}\0").encode_utf16().collect();
        Ok(Self {
            next: Pipe::new(&name, most, true)?,
            name,
            most,
        })
    }

    /// Waits until someone opens the pipe.
    pub fn accept(&mut self) -> Result<File> {
        self.next.connect()?;
        let next = loop {
            match Pipe::new(&self.name, self.most, false) {
                Err(error) if is(&*error, ERROR_PIPE_BUSY) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                next => break next?,
            }
        };
        Ok(std::mem::replace(&mut self.next, next).into())
    }

    /// As `accept`, for a pipe that is opened once.
    pub fn accept_one(self) -> Result<File> {
        self.next.connect()?;
        Ok(self.next.into())
    }
}

struct Pipe(File);

impl Pipe {
    fn new(name: &[u16], most: u32, first: bool) -> Result<Self> {
        const BUFFER: u32 = 1 << 20;
        let mut mode = PIPE_ACCESS_DUPLEX;
        if first {
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let security = OnlyThisUser::new()?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.0.0,
            bInheritHandle: false.into(),
        };
        let pipe = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                mode,
                PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                most,
                BUFFER,
                BUFFER,
                0,
                Some(&attributes),
            )
        };
        if pipe.is_invalid() {
            return Err(windows::core::Error::from_thread().into());
        }
        Ok(Self(unsafe { File::from_raw_handle(pipe.0) }))
    }

    fn connect(&self) -> Result<()> {
        match unsafe { ConnectNamedPipe(handle(&self.0), None) } {
            Ok(()) => Ok(()),
            // Opened between its making and this call. Closed again already is
            // found out by the first read.
            Err(error)
                if [ERROR_PIPE_CONNECTED, ERROR_NO_DATA]
                    .map(|code| code.to_hresult())
                    .contains(&error.code()) =>
            {
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }
}

impl From<Pipe> for File {
    fn from(pipe: Pipe) -> Self {
        pipe.0
    }
}

/// Whether an error is this one of Windows.
pub fn is(error: &(dyn std::error::Error + 'static), code: WIN32_ERROR) -> bool {
    let error = error.downcast_ref::<windows::core::Error>();
    error.is_some_and(|error| error.code() == code.to_hresult())
}

fn handle(file: &File) -> HANDLE {
    let raw: RawHandle = file.as_raw_handle();
    HANDLE(raw)
}

/// Opens a pipe of this user, and waits while all of its places are taken.
/// `None` if there is no such pipe.
pub fn open(name: &str, limit: Duration) -> Result<Option<File>> {
    let start = Instant::now();
    loop {
        // The other end learns who we are, and cannot act as us.
        let opened = File::options()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION.0)
            .open(format!("{FOLDER}{name}"));
        match opened {
            Ok(pipe) => {
                if !OnlyThisUser::owns(&pipe)? {
                    return Err(format!("{name} is another user's pipe").into());
                }
                return Ok(Some(pipe));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32)
                    && start.elapsed() < limit =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// Whether there is something to read. Fails once the other end is closed.
/// Unlike a read that waits, it leaves the pipe free for writing.
pub fn has_data(pipe: &File) -> Result<bool> {
    let mut length = 0;
    unsafe { PeekNamedPipe(handle(pipe), None, 0, None, Some(&mut length), None)? };
    Ok(length > 0)
}

/// The names of the pipes that begin with this.
pub fn names(prefix: &str) -> Vec<String> {
    let entries = std::fs::read_dir(FOLDER).into_iter().flatten();
    let mut names: Vec<_> = entries
        .filter_map(|entry| {
            Some(
                entry
                    .ok()?
                    .file_name()
                    .to_str()?
                    .strip_prefix(prefix)?
                    .into(),
            )
        })
        .collect();
    names.sort();
    names
}

/// The process that made the pipe.
pub fn server(pipe: &File) -> Result<u32> {
    let mut id = 0;
    unsafe { GetNamedPipeServerProcessId(handle(pipe), &mut id)? };
    Ok(id)
}

/// Waits until a process has ended. One that cannot be opened has.
pub fn wait_for_end(process: u32, limit: Duration) -> bool {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, process) }) else {
        return true;
    };
    let ended = unsafe { WaitForSingleObject(process, limit.as_millis() as u32) } == WAIT_OBJECT_0;
    let _ = unsafe { CloseHandle(process) };
    ended
}

/// This user's ID, such as `S-1-5-21-1-2-3-1001`.
pub fn user() -> Result<String> {
    let user = token(TokenUser)?;
    let sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    sid_text(sid)
}

fn sid_text(sid: PSID) -> Result<String> {
    let mut text = PWSTR::null();
    unsafe {
        ConvertSidToStringSidW(sid, &mut text)?;
        let result = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(result?)
    }
}

/// Something about this process, aligned as its structure needs.
fn token(class: TOKEN_INFORMATION_CLASS) -> Result<Vec<usize>> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)? };
    let mut value = vec![0usize; 64];
    let mut size = 0;
    let read = unsafe {
        GetTokenInformation(
            token,
            class,
            Some(value.as_mut_ptr().cast()),
            size_of_val(value.as_slice()) as u32,
            &mut size,
        )
    };
    let _ = unsafe { CloseHandle(token) };
    read?;
    Ok(value)
}

struct OnlyThisUser(PSECURITY_DESCRIPTOR);

impl OnlyThisUser {
    fn new() -> Result<Self> {
        let user = user()?;
        let mut rules = format!("O:{user}D:P(A;;GA;;;{user})");
        // An app that runs as administrator must not take steps from what does not.
        let label = token(TokenIntegrityLevel)?;
        let elevated = unsafe {
            let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            let last = u32::from(*GetSidSubAuthorityCount(sid)) - 1;
            *GetSidSubAuthority(sid, last) >= 0x3000
        };
        if elevated {
            rules.push_str("S:(ML;;NW;;;HI)");
        }
        let rules: Vec<u16> = rules.encode_utf16().chain([0]).collect();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(rules.as_ptr()),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
        }
        Ok(Self(descriptor))
    }

    fn owns(pipe: &File) -> Result<bool> {
        let mut descriptor = vec![0usize; 128];
        let mut size = 0;
        let mut owner = PSID::default();
        let mut defaulted = Default::default();
        unsafe {
            let descriptor = PSECURITY_DESCRIPTOR(descriptor.as_mut_ptr().cast());
            GetKernelObjectSecurity(
                handle(pipe),
                OWNER_SECURITY_INFORMATION.0,
                Some(descriptor),
                1024,
                &mut size,
            )?;
            GetSecurityDescriptorOwner(descriptor, &mut owner, &mut defaulted)?;
        }
        Ok(sid_text(owner)? == user()?)
    }
}

impl Drop for OnlyThisUser {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    fn name(name: &str) -> String {
        format!("winstage-test-{}-{name}", std::process::id())
    }

    #[test]
    fn only_this_user_and_only_one_owner() {
        let name = name("one");
        let mut listener = Listener::new(&name, 2).unwrap();
        assert!(Listener::new(&name, 2).is_err(), "the name was given twice");
        assert_eq!(names(&name), [""]);
        let client = open(&name, Duration::ZERO).unwrap().unwrap();
        assert_eq!(server(&client).unwrap(), std::process::id());
        let mut accepted = listener.accept().unwrap();
        (&client).write_all(b"hello").unwrap();
        let mut got = [0; 5];
        accepted.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello");
        let mut rules = PWSTR::null();
        let security = OnlyThisUser::new().unwrap();
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                security.0,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut rules,
                None,
            )
            .unwrap();
            let rules = rules.to_string().unwrap();
            assert_eq!(rules.matches("(A;").count(), 1, "{rules}");
        }
        drop((client, accepted, listener));
        assert!(open(&name, Duration::ZERO).unwrap().is_none());
    }

    #[test]
    fn a_full_pipe_is_waited_for() {
        let name = name("full");
        let mut listener = Listener::new(&name, 2).unwrap();
        let first = open(&name, Duration::ZERO).unwrap().unwrap();
        let accepted = listener.accept().unwrap();
        let _second = open(&name, Duration::ZERO).unwrap().unwrap();
        assert!(open(&name, Duration::ZERO).is_err());
        let third = std::thread::spawn(move || open(&name, Duration::from_secs(10)));
        let listening = std::thread::spawn(move || listener.accept().map(|pipe| (pipe, listener)));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!third.is_finished() && !listening.is_finished());
        drop((first, accepted));
        assert!(third.join().unwrap().unwrap().is_some());
        listening.join().unwrap().unwrap();
    }
}
