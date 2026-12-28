//! What must be known about an app before it starts: whether it can stay out
//! of sight at all, and what its kind needs on the command line.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

use windows::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FindClose, FindFirstFileW, WIN32_FIND_DATAW,
        },
        System::Registry::*,
    },
    core::PCWSTR,
};

use super::launch::wide;

/// Why this app cannot be started out of sight, if it cannot.
///
/// Windows starts a packaged app through a broker: outside our job, and on
/// the user's desktop. So does a program that only hands over to one.
pub fn refusal(exe: &Path) -> Option<String> {
    let name = exe.file_name()?.to_string_lossy().to_lowercase();
    let packaged = |what: &str| {
        Some(format!(
            "{} {what}. Windows would open it on your desktop, not out of sight, so winstage \
             does not start it. Use a build of the app that is a plain .exe",
            exe.display()
        ))
    };
    if is_alias(exe) {
        return packaged("is an alias of a packaged app");
    }
    let in_package = exe
        .ancestors()
        .skip(1)
        .any(|folder| folder.join("AppxManifest.xml").is_file())
        || exe
            .components()
            .any(|part| part.as_os_str().eq_ignore_ascii_case("WindowsApps"));
    if in_package {
        return packaged("belongs to a packaged app");
    }
    if redirected(exe, &name) {
        return packaged("is replaced by a packaged app on this PC");
    }
    if is_chromium(exe) {
        return Some(format!(
            "{} is a browser, or is built on one (Chromium, Electron, WebView2 runtime). Its \
             page processes crash under the limits that keep an app out of sight away from \
             your clipboard and your system settings. Without those limits winstage cannot \
             promise that your desktop stays as it is, so it does not start it yet",
            exe.display()
        ));
    }
    let windows = std::env::var_os("SystemRoot").map(PathBuf::from);
    if windows.is_some_and(|windows| exe.starts_with(windows)) {
        match name.as_str() {
            "calc.exe" => return packaged("only starts the packaged Calculator"),
            "explorer.exe" => {
                return Some(format!(
                    "{} hands over to the Explorer that runs your desktop, and its window \
                     opens there. winstage does not start it",
                    exe.display()
                ));
            }
            _ => {}
        }
    }
    None
}

/// A file in `%LOCALAPPDATA%\Microsoft\WindowsApps` that stands for a packaged app.
fn is_alias(path: &Path) -> bool {
    const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
    let Ok(path) = wide(path.as_os_str()) else {
        return false;
    };
    let mut found = WIN32_FIND_DATAW::default();
    let Ok(search) = (unsafe { FindFirstFileW(PCWSTR(path.as_ptr()), &mut found) }) else {
        return false;
    };
    let _ = unsafe { FindClose(search) };
    found.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        && found.dwReserved0 == IO_REPARSE_TAG_APPEXECLINK
}

/// Windows 11 starts the packaged Notepad in place of `System32\notepad.exe`
/// when its alias is on. Both parts are read here, and nothing is written.
fn redirected(exe: &Path, name: &str) -> bool {
    let alias = std::env::var_os("LOCALAPPDATA").map(|local| {
        PathBuf::from(local)
            .join("Microsoft\\WindowsApps")
            .join(name)
    });
    if !alias.is_some_and(|alias| is_alias(&alias)) {
        return false;
    }
    let options = format!(
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\{name}"
    );
    (0..16).any(|filter| {
        let key = format!("{options}\\{filter}");
        number(&key, "AppExecutionAliasRedirect") == Some(1)
            && string(&key, "FilterFullPath")
                .is_some_and(|path| exe.as_os_str().eq_ignore_ascii_case(path))
    })
}

fn number(key: &str, value: &str) -> Option<u32> {
    let (key, value) = (wide(OsStr::new(key)).ok()?, wide(OsStr::new(value)).ok()?);
    let mut number = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut number as *mut u32).cast()),
            Some(&mut bytes),
        )
    };
    (result == ERROR_SUCCESS).then_some(number)
}

fn string(key: &str, value: &str) -> Option<String> {
    let (key, value) = (wide(OsStr::new(key)).ok()?, wide(OsStr::new(value)).ok()?);
    let mut text = [0u16; 520];
    let mut bytes = size_of_val(&text) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if result != ERROR_SUCCESS {
        return None;
    }
    let end = text.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&text[..end]).ok()
}

/// What a kind of app needs to be usable and to stay apart, for this run only.
#[derive(Default)]
pub struct Adapted {
    /// Go before the caller's arguments.
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, Option<OsString>)>,
    pub notes: Vec<String>,
    pub profile: Option<PathBuf>,
    /// The app locks its own processes in, as a browser does with its pages.
    /// They crash when our job limits what they may do with windows.
    pub sandboxed: bool,
}

pub fn adapt(exe: &Path, args: &[OsString]) -> Adapted {
    let mut adapted = Adapted::default();
    // A web view inside any app lists its page only when asked to.
    adapted.env.push((
        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS".into(),
        Some(ACCESSIBLE.into()),
    ));
    // Set by tools built on Electron, and makes an Electron app run as plain Node.
    adapted.env.push(("ELECTRON_RUN_AS_NODE".into(), None));
    if !is_chromium(exe) {
        return adapted;
    }
    adapted.sandboxed = true;
    adapted.notes.push(
        "A browser shares your clipboard: what a page copies lands there. Other apps are \
         kept from it, but a browser's pages crash under that limit"
            .into(),
    );
    let given = |switch: &str| {
        args.iter()
            .any(|arg| arg.to_string_lossy().starts_with(switch))
    };
    // Chromium lists the controls of a page only when asked to.
    if !given(ACCESSIBLE) {
        adapted.args.push(ACCESSIBLE.into());
    }
    // With the user's profile, it would hand over to the copy the user has
    // open, and the window would open there.
    if !given("--user-data-dir") {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let profile = std::env::temp_dir().join(format!(
            "winstage-profile-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut arg = OsString::from("--user-data-dir=");
        arg.push(&profile);
        adapted.args.push(arg);
        adapted.notes.push(
            "Started with an empty profile, so it stays apart from a copy you have open. \
             Pass --user-data-dir=FOLDER to choose one"
                .into(),
        );
        adapted.profile = Some(profile);
    }
    for quiet in [
        "--no-first-run",
        "--no-default-browser-check",
        "--mute-audio",
    ] {
        if !given(quiet) {
            adapted.args.push(quiet.into());
        }
    }
    adapted
}

const ACCESSIBLE: &str = "--force-renderer-accessibility";

/// A browser, or an app built on one, such as Electron: its files lie next to it.
fn is_chromium(exe: &Path) -> bool {
    let Some(folder) = exe.parent() else {
        return false;
    };
    let beside = |name: &str| folder.join(name).exists();
    if ["resources.pak", "icudtl.dat", "v8_context_snapshot.bin"]
        .iter()
        .any(|file| beside(file))
    {
        return true;
    }
    // Chrome and Edge keep them one folder down, named by version.
    std::fs::read_dir(folder).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(|first: char| first.is_ascii_digit())
                && name.chars().all(|c| c.is_ascii_digit() || c == '.')
                && entry.path().join("resources.pak").exists()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system(name: &str) -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join(name)
    }

    #[test]
    fn refuses_apps_windows_would_open_on_the_users_desktop() {
        let calculator = refusal(&system("calc.exe")).expect("calc.exe is a stub");
        assert!(calculator.contains("packaged Calculator"), "{calculator}");
        assert!(refusal(&system("explorer.exe")).is_some());
        assert!(
            refusal(Path::new(
                r"C:\Program Files\WindowsApps\Some.App_1.0_x64__abc\App.exe"
            ))
            .is_some()
        );
        // Plain programs start.
        assert_eq!(refusal(&system("cmd.exe")), None);
        assert_eq!(refusal(&std::env::current_exe().unwrap()), None);
    }

    #[test]
    fn refuses_an_alias_and_what_it_replaces() {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let alias = local.join("Microsoft\\WindowsApps\\notepad.exe");
        if !alias.exists() && !is_alias(&alias) {
            eprintln!("skipped: no packaged Notepad on this PC");
            return;
        }
        assert!(refusal(&alias).unwrap().contains("alias"));
        let replaced = refusal(&system("notepad.exe")).expect("Notepad is redirected");
        assert!(
            replaced.contains("replaced by a packaged app"),
            "{replaced}"
        );
    }

    #[test]
    fn a_browser_gets_a_profile_of_its_own_and_lists_its_page() {
        let folder = std::env::temp_dir().join(format!("winstage-kinds-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("resources.pak"), b"").unwrap();
        let exe = folder.join("app.exe");

        assert!(refusal(&exe).unwrap().contains("is a browser"));
        let adapted = adapt(&exe, &[]);
        let args: Vec<_> = adapted
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&ACCESSIBLE.to_string()), "{args:?}");
        assert!(args.iter().any(|arg| arg.starts_with("--user-data-dir=")));
        assert!(adapted.profile.is_some() && adapted.sandboxed && adapted.notes.len() == 2);

        let own = adapt(&exe, &["--user-data-dir=C:\\mine".into()]);
        assert!(own.profile.is_none() && own.notes.len() == 1);

        // Edge and Chrome: the files lie in a folder named by the version.
        std::fs::remove_file(folder.join("resources.pak")).unwrap();
        for (name, browser) in [("131.0.2903.86", true), ("Microsoft-Edge-WebView", false)] {
            std::fs::create_dir_all(folder.join(name)).unwrap();
            std::fs::write(folder.join(name).join("resources.pak"), b"").unwrap();
            assert_eq!(adapt(&exe, &[]).sandboxed, browser, "{name}");
            std::fs::remove_dir_all(folder.join(name)).unwrap();
        }

        std::fs::remove_dir_all(&folder).unwrap();
        assert!(adapt(&exe, &[]).args.is_empty(), "not a browser any more");
        assert_eq!(refusal(&exe), None);
        // System32 holds a web view in a folder, which makes no browser of charmap.
        assert!(!adapt(&system("charmap.exe"), &[]).sandboxed);
    }
}
