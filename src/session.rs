//! An app that stays open out of sight while commands come and go.
//!
//! `App` is the open app, and lives on one thread. `host` is the process that
//! keeps one for the commands, and `client` how a command finds and asks it.
//! `run` is a host for `winstage run`: one app, from its start to its end.
//! No command uses an `App` in its own process, which is on the user's desktop.

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, POINT, RECT},
        Graphics::Gdi::ClientToScreen,
        System::StationsAndDesktops::{EnumDesktopWindows, HDESK},
        UI::{Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
    },
    core::BOOL,
};
use winstage::{
    Action, Control, Frame, Rect, Result, Step,
    hidden_desktop::{Options, Stage},
};

use crate::{
    outside::{
        Outside, SYSTEMS, kinds, limits,
        watch::{Ending, State},
    },
    way::{self, Shot, Trust, Way, Window},
};
use inside::Inside;
pub use inside::resolve;
use view::{Picture, View};

pub mod changes;
pub mod client;
mod desktop;
pub mod host;
mod inside;
mod pipe;
mod process;
pub mod run;
pub mod view;

/// How long an app may keep moving after a step. One that never stops gets
/// less time from then on.
const SETTLE: Duration = Duration::from_secs(1);
const RESTLESS: Duration = Duration::from_millis(100);
/// How long an app that no longer takes requests may still be saving something.
const LEAVING: Duration = Duration::from_secs(3);
/// How many windows a picture shows, at most.
const MOST_WINDOWS: usize = 12;

const fn sum<const COUNT: usize>(parts: [Duration; COUNT]) -> Duration {
    let mut sum = Duration::ZERO;
    let mut at = 0;
    while at < COUNT {
        sum = sum.saturating_add(parts[at]);
        at += 1;
    }
    sum
}

/// The most that one step may take from outside, and with the library.
const STEPS: [Duration; 2] = [
    sum([
        limits::WINDOWS,
        limits::PERFORM,
        SETTLE,
        limits::SETTLE,
        LEAVING,
    ]),
    // Which control is meant, the step itself, and the rest after it.
    sum([
        limits::WINDOWS,
        inside::LIMIT,
        inside::LIMIT,
        limits::LOOK,
        SETTLE,
        inside::LIMIT,
        LEAVING,
    ]),
];
/// And a whole look at the app: windows, controls, and all of the pictures.
const LOOKS: [Duration; 2] = [
    sum([
        SETTLE,
        limits::SETTLE,
        limits::WINDOWS,
        limits::CONTROLS,
        limits::PICTURE,
        limits::WINDOWS,
        limits::PICTURE,
        limits::NOTES,
    ]),
    sum([
        SETTLE,
        inside::LIMIT,
        inside::LIMIT,
        inside::LIMIT,
        limits::WINDOWS,
        limits::PICTURE,
        limits::NOTES,
    ]),
];

/// How long one piece of work may take until the command is told that the app
/// hangs. Longer than all limits below it together, which say more. They also
/// find out that an app does hang, long before this.
pub const HUNG: Duration = {
    let all = [STEPS[0], STEPS[1], LOOKS[0], LOOKS[1]];
    let mut longest = Duration::ZERO;
    let mut at = 0;
    while at < all.len() {
        if all[at].as_millis() > longest.as_millis() {
            longest = all[at];
        }
        at += 1;
    }
    longest.saturating_add(Duration::from_secs(5))
};

/// Why an app did not do what it was told.
#[derive(Debug, PartialEq)]
pub enum Trouble {
    /// It has ended, with this exit code.
    Exited(u32),
    Failed(String),
    /// Something reached the user's desktop, or could have: a window of the app
    /// or a change there. The app was ended for it. Never a fault that a check
    /// found, and the first thing to tell the person.
    Harm(String),
}

type Done<T> = std::result::Result<T, Trouble>;

pub struct Start<'a> {
    pub app: &'a Path,
    pub args: &'a [OsString],
    /// Takes what the app prints.
    pub output: &'a File,
    /// Where an app with the library puts a recording of every frame.
    pub recording: Option<&'a Path>,
}

/// An open app.
pub struct App {
    // Before the stage, whose handles it uses.
    outside: Outside,
    stage: Arc<Stage>,
    embedded: bool,
    inside: Inside,
    /// A throwaway folder that the app keeps its data in.
    profile: Option<PathBuf>,
    notes: Vec<String>,
    /// The user's desktop before the app started.
    before: State,
    /// What was found there. Stays once it is known.
    harm: Option<String>,
    /// How many actions it was told.
    actions: usize,
    /// It did not come to rest the last time.
    restless: bool,
    /// When the last action of an app with the library began, in milliseconds
    /// on the clock of its recording.
    pub began: Option<f64>,
}

impl App {
    /// Starts it. The calling thread goes to the app's desktop, so it must not
    /// have made a window, and it is the only one that may use the result.
    pub fn start(start: &Start) -> Result<Self> {
        let pipe = format!("winstage-app-{}-{:?}", std::process::id(), unsafe {
            windows::Win32::System::Com::CoCreateGuid()?
        });
        let inside = Inside::listen(&pipe)?;
        let pipe = OsString::from(format!(r"\\.\pipe\{pipe}"));
        let mut env: Vec<(&OsStr, Option<&OsStr>)> =
            vec![(OsStr::new("WINSTAGE_PIPE"), Some(&pipe))];
        let given = std::env::var(process::GIVEN).unwrap_or_default();
        env.push((OsStr::new(process::GIVEN), None));
        // Set or removed, so nothing is taken over from this process.
        env.push((
            OsStr::new("WINSTAGE_RECORD"),
            start.recording.map(Path::as_os_str),
        ));
        if let Some(reason) = kinds::refusal(start.app) {
            return Err(reason.into());
        }
        let adapted = kinds::adapt(start.app, start.args);
        for (name, value) in &adapted.env {
            // What the person has chosen counts more.
            if !given
                .split('=')
                .any(|given| name.eq_ignore_ascii_case(given))
            {
                env.push((name, value.as_deref()));
            }
        }
        let args = adapted.args.iter().chain(start.args);
        let args: Vec<_> = args.map(OsString::as_os_str).collect();
        let mut options = Options::default();
        options.env = &env;
        options.output = Some(start.output);
        // Without it nobody could tell what the app does to that desktop.
        let (before, at_end) = desktop::before()?;
        let stage = Stage::start(start.app, &args, &options)
            .map_err(|cause| cannot_start(start.app, &*cause))?;
        stage.enter()?;
        let [job, process, desktop] = stage.handles();
        let (job, process) = (HANDLE(job), HANDLE(process));
        // For an app with the library, too: it sees to it that no window opens
        // on the user's desktop.
        let outside =
            Outside::attach_from(job, process, stage.process_id(), HDESK(desktop), before)?;
        Ok(Self {
            stage: Arc::new(stage),
            embedded: inside::is_embedded(start.app),
            inside,
            outside,
            profile: adapted.profile,
            notes: adapted.notes,
            before: at_end,
            harm: None,
            actions: 0,
            restless: false,
            began: None,
        })
    }

    /// For ending the app from another thread.
    pub fn stage(&self) -> Arc<Stage> {
        self.stage.clone()
    }

    /// A throwaway folder that the app keeps its data in. It goes with this.
    pub fn profile(&self) -> Option<&Path> {
        self.profile.as_deref()
    }

    /// Whether the app has the library in it and uses it.
    pub fn is_inside(&mut self) -> bool {
        self.inside.connected().unwrap_or(false)
    }

    pub fn inside(&mut self) -> &mut Inside {
        &mut self.inside
    }

    /// Waits until the app shows a window and has come to rest. False if it
    /// has not shown one within the limit.
    pub fn wait_until_ready(&mut self, limit: Duration) -> Done<bool> {
        /// How long an app with the library may show a window without using it.
        const PATIENCE: Duration = Duration::from_secs(2);
        let start = Instant::now();
        let mut shown: Option<Instant> = None;
        loop {
            if self.inside.connected().map_err(failed)? {
                break;
            }
            if let Some(trouble) = self.ended(false) {
                return Err(trouble);
            }
            if shown.is_none() && !windows().map_err(failed)?.is_empty() {
                shown = Some(Instant::now());
            }
            if shown.is_some_and(|shown| !self.embedded || shown.elapsed() >= PATIENCE) {
                break;
            }
            if start.elapsed() >= limit {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        // Longer than after a step: an app loads what it shows.
        self.settle_within(3 * SETTLE)?;
        Ok(true)
    }

    fn way(&mut self) -> Result<&mut dyn Way> {
        // An app may start the one with the library late.
        if self.inside.connected()? {
            return Ok(&mut self.inside);
        }
        Ok(&mut self.outside)
    }

    fn ask<T>(&mut self, work: impl FnOnce(&mut dyn Way) -> Result<T>) -> Done<T> {
        let result = self.way().and_then(work);
        result.map_err(|error| self.explain(error))
    }

    fn explain(&mut self, error: Box<dyn std::error::Error + Send + Sync>) -> Trouble {
        if let Some(ending) = error.downcast_ref::<Ending>() {
            // The guard has ended the app.
            let harm = self.harm.get_or_insert_with(|| ending.to_string());
            return Trouble::Harm(harm.clone());
        }
        // An app that is on its way out cannot answer. Give it time to get there.
        let leaving = self.is_leaving() || self.inside.gone;
        self.ended(leaving).unwrap_or_else(|| failed(error))
    }

    pub fn windows(&mut self) -> Done<Vec<Window>> {
        self.ask(|way| way.windows())
    }

    pub fn controls(&mut self) -> Done<Vec<Control>> {
        self.ask(|way| way.controls())
    }

    /// Whether the last list of controls was cut short.
    pub fn is_cut(&mut self) -> bool {
        self.way().is_ok_and(|way| way.is_cut())
    }

    /// Why the last list, which was this one, does not tell what is not there.
    pub fn gaps(&mut self, controls: &[Control]) -> Option<&'static str> {
        if self.is_cut() {
            return Some("the list of controls is incomplete");
        }
        // Many that draw everything themselves are like this.
        let silent = controls.is_empty() && !self.is_inside();
        silent.then_some("the app tells Windows nothing about its controls")
    }

    pub fn picture(&mut self, window: Option<isize>) -> Done<Shot> {
        self.ask(|way| way.picture(window))
    }

    /// The main window, and all others that are open.
    pub fn view(&mut self) -> Done<View> {
        let main = self.picture(None)?;
        let mut windows = self.windows()?;
        if self.is_inside() && windows.len() > 1 {
            // Told with the places that their pictures from outside have. The
            // app itself gives only what it draws.
            let first = windows[0].handle;
            if let Ok(seen) = self.outside.windows() {
                windows = seen;
                windows.sort_by_key(|window| window.handle != first);
            }
        }
        if windows.is_empty() {
            return Ok(View {
                main,
                window: None,
                others: Vec::new(),
            });
        }
        let mut window = windows.remove(0);
        if !windows.is_empty() && self.is_inside() {
            window.bounds = place_of(&window, &main.frame);
        }
        // All of them together have the time of one.
        let end = Instant::now() + limits::PICTURE;
        let mut others = Vec::new();
        for (index, other) in windows.into_iter().enumerate() {
            let left = end.saturating_duration_since(Instant::now());
            if index + 1 >= MOST_WINDOWS || left.is_zero() {
                let why = "there was no time for it, or too many are open";
                others.push((other, Err(why.into())));
                continue;
            }
            let shot = self.outside.picture_within(other.handle, left);
            let shot = match shot.map_err(|cause| self.explain(cause)) {
                Ok(shot) => Ok(shot),
                Err(Trouble::Failed(cause)) => Err(cause),
                Err(trouble) => return Err(trouble),
            };
            others.push((other, shot));
        }
        Ok(View {
            main,
            window: Some(window),
            others,
        })
    }

    /// Fails for a control in a window that a dialog blocks, as it does from
    /// outside. A control that names no window is in the main one.
    fn refuse_blocked(&mut self, id: &str) -> Done<()> {
        let windows = self.windows()?;
        if windows.iter().all(|window| window.enabled) {
            return Ok(());
        }
        let controls = self.controls()?;
        let Ok(index) = resolve(&controls, id) else {
            // The step itself says what there is instead.
            return Ok(());
        };
        let control = &controls[index];
        let window = control.state["window"]
            .as_i64()
            .map(|window| window as isize);
        let window = window.or(windows.first().map(|main| main.handle));
        let refusal = window.and_then(|window| way::refusal(&control.id, &windows, window));
        refusal.map_or(Ok(()), |refusal| Err(Trouble::Failed(refusal)))
    }

    /// What the way in wants to have passed on.
    pub fn notes(&mut self) -> Vec<String> {
        let mut notes = std::mem::take(&mut self.notes);
        notes.extend(self.way().map(|way| way.notes()).unwrap_or_default());
        notes
    }

    /// Waits until nothing moves any more, but not forever.
    pub fn settle(&mut self) -> Done<()> {
        self.settle_within(if self.restless { RESTLESS } else { SETTLE })
    }

    /// It was still moving when the last wait for it was over.
    pub fn is_restless(&self) -> bool {
        self.restless
    }

    fn settle_within(&mut self, limit: Duration) -> Done<()> {
        self.restless = !self.ask(|way| way.settle(limit))?;
        Ok(())
    }

    /// Does one step as a person would. A picture is the result of a picture step.
    pub fn step(&mut self, step: &Step) -> Done<Option<Picture>> {
        if let Step::Action(Action::Resize { .. }) = step {
            // A person could not take hold of its border.
            let windows = self.windows()?;
            let main = windows.first().map(|main| main.handle);
            let refusal = main.and_then(|main| way::refusal("its size", &windows, main));
            if let Some(refusal) = refusal {
                return Err(Trouble::Failed(refusal));
            }
        }
        self.do_step(step)
    }

    /// The same, but the main window gets another size also while a dialog
    /// blocks it.
    fn do_step(&mut self, step: &Step) -> Done<Option<Picture>> {
        match step {
            Step::Action(action) => {
                self.actions += 1;
                let inside = self.is_inside();
                if inside && let Some(id) = action.control() {
                    self.refuse_blocked(id)?;
                }
                if inside {
                    // The way from outside counts and looks by itself.
                    let step = format!("step {} ({action})", self.actions);
                    self.outside.step(&step);
                }
                self.ask(|way| way.perform(action))?;
                self.began = inside.then_some(self.inside.at);
                if inside && let Err(error) = self.outside.look_now() {
                    return Err(self.explain(error));
                }
                self.settle()?;
                let leaving = self.is_leaving();
                self.ended(leaving).map_or(Ok(None), Err)
            }
            Step::Wait(time) => match self.stage.wait(*time).map_err(failed)? {
                Some(_) => self.ended(false).map_or(Ok(None), Err),
                None => Ok(None),
            },
            Step::Picture(name) => {
                self.inside.label = name.display().to_string();
                let view = self.view();
                self.inside.label.clear();
                let picture = view?.compose();
                match &picture.frame {
                    None => Err(Trouble::Failed(picture.problem())),
                    Some(_) => Ok(Some(picture)),
                }
            }
            other => Err(Trouble::Failed(format!("{other} is not supported"))),
        }
    }

    /// It shows no window any more.
    fn is_leaving(&self) -> bool {
        windows().is_ok_and(|windows| windows.is_empty())
    }

    /// The exit code, once the app is over. One that has handed over to
    /// another process of its own is not, as long as that shows a window.
    fn exited(&self, leaving: bool) -> Option<u32> {
        let wait = match leaving {
            true if self.inside.gone => LEAVING,
            true => Duration::from_millis(500),
            false => Duration::ZERO,
        };
        let code = self.stage.wait(wait).ok()??;
        let others = self.stage.processes().unwrap_or(0) > 0;
        (!others || self.is_leaving()).then_some(code)
    }

    /// Why the app is over, once it is: by itself, or because the guard ended it.
    pub fn ended(&mut self, leaving: bool) -> Option<Trouble> {
        let code = self.exited(leaving)?;
        self.find_harm();
        if self.harm.is_none() {
            self.harm = desktop::harm_since(&self.before);
        }
        Some(match &self.harm {
            Some(harm) => Trouble::Harm(harm.clone()),
            None => Trouble::Exited(code),
        })
    }

    /// Asks the guard, which has nothing more to do after that.
    fn find_harm(&mut self) {
        if self.harm.is_some() {
            return;
        }
        // A call that the app held comes back a moment after the app has ended,
        // and only then can the guard look for the last time.
        std::thread::sleep(Duration::from_millis(10));
        self.harm = self.outside.end();
        // Also those that the person has opened meanwhile.
        if let Some(windows) = self.outside.seen_windows() {
            self.before.windows = windows;
        }
    }

    /// Ends the app in the order that is easiest on the user's desktop, and
    /// says what is different there, if anything.
    pub fn finish(&mut self) -> Option<String> {
        // Closes open menus and looks once more, so before the app ends.
        self.find_harm();
        let ended = self.stage.end();
        if self.harm.is_none() {
            // The end itself may have done something.
            self.harm = desktop::harm_since(&self.before);
        }
        if let (None, Err(cause)) = (&self.harm, ended) {
            self.harm = Some(format!(
                "The app could not be ended and may still run: {cause}"
            ));
        }
        self.harm.clone()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.stage.end();
        if let Some(profile) = &self.profile {
            remove(profile);
        }
    }
}

/// Deletes a folder that an app used until just now.
fn remove(folder: &Path) {
    // Windows lets go of the files a moment after the processes end.
    for _ in 0..40 {
        if std::fs::remove_dir_all(folder).is_ok() || !folder.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

impl Trust {
    /// Why a picture must not stand for the whole window: neither kept, nor
    /// compared with a kept one.
    pub fn why_not_whole(&self) -> Option<String> {
        match self {
            Self::Partial(reason) => Some(view::not_whole(reason)),
            other => other.problem().map(Into::into),
        }
    }

    /// Why a picture must not be shown as what the app looks like.
    pub fn problem(&self) -> Option<&'static str> {
        match self {
            Self::Good | Self::Partial(_) => None,
            Self::Blank => Some("No picture: Windows gives only a blank one of this app"),
            Self::Stale => Some(
                "No picture: it stayed the same although the controls changed, so it cannot be trusted",
            ),
        }
    }
}

fn failed(error: impl ToString) -> Trouble {
    Trouble::Failed(error.to_string())
}

fn cannot_start(
    app: &Path,
    cause: &(dyn std::error::Error + Send + Sync + 'static),
) -> Box<dyn std::error::Error + Send + Sync> {
    let code = cause
        .downcast_ref::<windows::core::Error>()
        .map(|error| error.code().0 as u32 & 0xffff);
    let advice = match code {
        Some(193 | 216) => "It is not an app this PC can run",
        Some(206) => "The path or the arguments are too long",
        Some(740) => "It asks to run as administrator. Make a test build whose manifest does not",
        _ => return format!("cannot start {}: {cause}", app.display()).into(),
    };
    format!("cannot start {}. {advice}", app.display()).into()
}

/// Where the picture that an app gives of its main window lies: it is the whole
/// window, or only what is in its frame.
fn place_of(window: &Window, frame: &Frame) -> Rect {
    let [width, height] = frame.size();
    let hwnd = HWND(window.handle as *mut _);
    let (mut area, mut corner) = (RECT::default(), POINT::default());
    let inner = unsafe {
        GetClientRect(hwnd, &mut area).is_ok() && ClientToScreen(hwnd, &mut corner).as_bool()
    };
    let whole = (window.bounds.width, window.bounds.height) == (width, height);
    let [x, y] = match inner && !whole {
        true => [corner.x, corner.y],
        false => [window.bounds.x, window.bounds.y],
    };
    Rect::new(x, y, width, height)
}

/// The windows that can be seen on the desktop of this thread, the main one first.
fn windows() -> Result<Vec<Window>> {
    unsafe extern "system" fn add(window: HWND, windows: LPARAM) -> BOOL {
        let mut bounds = RECT::default();
        let shown = unsafe {
            IsWindowVisible(window).as_bool()
                && !IsIconic(window).as_bool()
                && GetWindowRect(window, &mut bounds).is_ok()
        };
        let (width, height) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
        let mut class = [0; 128];
        let length = unsafe { GetClassNameW(window, &mut class) }.max(0) as usize;
        let class = String::from_utf16_lossy(&class[..length]);
        if shown && width > 0 && height > 0 && !SYSTEMS.contains(&class.as_str()) {
            let windows = unsafe { &mut *(windows.0 as *mut Vec<Window>) };
            let mut title = [0; 256];
            // Asks Windows, not the app, which may be hung.
            let length = unsafe { InternalGetWindowText(window, &mut title) }.max(0) as usize;
            let owner = unsafe { GetWindow(window, GW_OWNER) }.unwrap_or_default();
            windows.push(Window {
                handle: window.0 as isize,
                title: String::from_utf16_lossy(&title[..length]),
                class,
                bounds: Rect::new(bounds.left, bounds.top, width as u32, height as u32),
                foreground: unsafe { is_active(window) },
                enabled: unsafe { IsWindowEnabled(window) }.as_bool(),
                behind: windows.len(),
                owner: (!owner.is_invalid()).then_some(owner.0 as isize),
            });
        }
        true.into()
    }
    let mut windows: Vec<Window> = Vec::new();
    // Reports a failure when the desktop has no windows at all.
    let _ = unsafe { EnumDesktopWindows(None, Some(add), LPARAM(&raw mut windows as isize)) };
    windows.sort_by_key(|window| {
        let area = u64::from(window.bounds.width) * u64::from(window.bounds.height);
        (window.owner.is_some(), std::cmp::Reverse(area))
    });
    Ok(windows)
}

/// Whether the window has the keys within its thread. A desktop that is not
/// shown has no foreground window.
unsafe fn is_active(window: HWND) -> bool {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let thread = GetWindowThreadProcessId(window, None);
        GetGUIThreadInfo(thread, &mut info).is_ok() && info.hwndActive == window
    }
}

/// An absolute path to the app. A bare name is also looked up in PATH.
pub fn find_app(app: &OsStr) -> Result<PathBuf> {
    let given = Path::new(app);
    let extension = given
        .extension()
        .map(|extension| extension.to_ascii_lowercase());
    if let Some(script @ ("bat" | "cmd" | "ps1")) = extension.as_deref().and_then(OsStr::to_str) {
        return Err(format!(
            "{} is a .{script} script. Give the .exe it starts",
            given.display()
        )
        .into());
    }
    let mut names = vec![given.to_path_buf()];
    if extension.is_none_or(|extension| extension != "exe") {
        let mut name = app.to_os_string();
        name.push(".exe");
        names.push(name.into());
    }
    let mut folders = vec![PathBuf::new()];
    if given.components().count() == 1 && !given.has_root() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        folders.extend(std::env::split_paths(&path));
    }
    for folder in folders {
        for name in &names {
            let path = std::path::absolute(folder.join(name))?;
            if path.is_file() {
                return Ok(path);
            }
        }
    }
    Err(format!(
        "no app at {}. Build it first, or correct the path",
        std::path::absolute(given)?.display()
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_apps_by_path_name_and_search_path() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(find_app(exe.as_os_str()).unwrap(), exe);
        assert_eq!(find_app(exe.with_extension("").as_os_str()).unwrap(), exe);
        assert!(find_app(OsStr::new("cmd")).unwrap().is_absolute());
        for (app, expected) in [("build.cmd", ".cmd script"), (r"no\such.exe", "Build it")] {
            let error = find_app(OsStr::new(app)).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }
}
