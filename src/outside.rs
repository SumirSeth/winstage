//! The way into any app from outside, with no change to the app.
//!
//! Controls come from UI Automation, actions go through its patterns or as
//! posted messages, and pictures come from `PrintWindow`. All of it happens
//! on the app's own desktop, which is never shown.
//!
//! Start an app with [`Outside::open`]. A caller that keeps the desktop, the
//! job and the app itself uses [`Outside::attach`].
//!
//! Every call into another app can block for as long as that app likes. So
//! the work is done on a thread of its own, and each call has a time limit.
//! An app that hangs costs that limit and an honest answer, not the session.
//!
//! That thread is attached to the app's desktop before it does anything, and
//! it is the only one of ours that calls UI Automation. A second thread, the
//! guard, attaches itself to the user's desktop and only reads: it ends the
//! run when a window of the app shows up there, when the user's desktop is no
//! longer as it was before the app started, or when it cannot be read any
//! more ([`watch`]). Without a working guard no app is started.
//!
//! UI Automation and COM make threads of their own inside this process.
//! Those start on the desktop that the process was started on. So the
//! process that uses this module should itself be started on the app's
//! hidden desktop (`lpDesktop`): then nothing that calls into the app can
//! sit on the user's desktop. In a process on the user's desktop, only our
//! own threads are kept apart.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::OsString,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst},
        mpsc::{Sender, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HANDLE, HWND},
    System::{
        JobObjects::TerminateJobObject,
        StationsAndDesktops::{GetUserObjectInformationW, HDESK, SetThreadDesktop, UOI_NAME},
    },
    UI::{
        Accessibility::IUIAutomationElement,
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
        Input::KeyboardAndMouse::IsWindowEnabled,
        WindowsAndMessaging::{GUI_INMENUMODE, GUITHREADINFO, GetGUIThreadInfo, IsWindow},
    },
};
use winstage::{Action, Control, Rect, Result};

use crate::way::{Shot, Trust, Way, Window};

mod act;
mod calls;
mod controls;
mod desktop;
/// For a caller that starts the app itself: [`kinds::refusal`] before it does.
pub mod kinds;
mod launch;
mod picture;
mod settle;
#[cfg(test)]
mod tests;
mod uia;
/// For a caller that starts the app itself: [`watch::State::read`] before it does.
pub mod watch;

pub use launch::{App, Start};

use calls::{Calls, SILENT};
use controls::Names;
pub use controls::missing;
pub use desktop::SYSTEMS;
use desktop::{Found, Guard};
use uia::{Item, Limits, Uia};
use watch::{Ending, Harm, State};

fn error(message: impl Into<String>) -> Box<dyn std::error::Error + Send + Sync> {
    message.into().into()
}

/// A control of the last list, with what is needed to act on it.
#[derive(Clone)]
struct Entry {
    control: Control,
    item: Item,
    element: IUIAutomationElement,
    /// The row that it is a part of, and the name of that.
    row: Option<(IUIAutomationElement, String)>,
    /// The top-level window it is in.
    top: HWND,
    /// Its own window, or the nearest one around it.
    hwnd: HWND,
}

/// The text that each control of a window shows, and where, by its ID.
type Shown = HashMap<String, (String, Rect)>;

/// The work itself. Lives on a thread of its own that is attached to the
/// app's desktop: see [`Outside`].
struct Inner {
    // Dropped first: it uses the job.
    guard: Guard,
    uia: Uia,
    names: Names,
    job: HANDLE,
    process: HANDLE,
    root_pid: u32,
    desktop: HDESK,
    main: Option<HWND>,
    /// The same, for the threads that ask whether it answers.
    main_window: Arc<AtomicIsize>,
    /// The caller still waits for what is done now.
    wanted: Arc<AtomicBool>,
    /// The app has read its first messages.
    started: bool,
    last: Vec<Entry>,
    /// Some of the controls are not in it.
    cut: bool,
    /// The control that keys go to: the last one clicked or focused.
    target: Option<Vec<i32>>,
    /// The window that was active before that step.
    front: Option<HWND>,
    /// The last key that may have moved the focus since then.
    moved: Option<act::Moved>,
    notes: Vec<String>,
    /// Notes that are given only once.
    told: HashSet<&'static str>,
    /// For each window, its last picture and the text its controls had then.
    shots: HashMap<isize, (picture::Raw, Shown)>,
    /// The tiles of the main window that settle has seen change without end.
    repeats: Vec<bool>,
    /// What the app looked like when settle last found it ready. Gone after a step.
    settled: Option<settle::Look>,
    /// How many steps were done, and what is told about the user's desktop.
    steps: usize,
    harm: Arc<Mutex<Harm>>,
}

impl Inner {
    fn new(
        job: HANDLE,
        process: HANDLE,
        root_pid: u32,
        desktop: HDESK,
        before: State,
        harm: Arc<Mutex<Harm>>,
        main_window: Arc<AtomicIsize>,
    ) -> Result<Self> {
        unsafe { SetThreadDesktop(desktop)? };
        if matches!(desktop_name(desktop).as_deref(), None | Some("Default")) {
            return Err(error(
                "the way from outside works only on a desktop of its own, never on the user's",
            ));
        }
        // Positions in real pixels, whatever the scale. For this thread only.
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        Ok(Self {
            guard: Guard::start(job, before, harm.clone())?,
            uia: Uia::new()?,
            names: Names::default(),
            job,
            process,
            root_pid,
            desktop,
            main: None,
            main_window,
            wanted: Arc::default(),
            started: false,
            last: Vec::new(),
            cut: false,
            target: None,
            front: None,
            moved: None,
            notes: Vec::new(),
            told: HashSet::new(),
            shots: HashMap::new(),
            repeats: Vec::new(),
            settled: None,
            steps: 0,
            harm,
        })
    }

    /// Every call starts here: once the guard has ended the app, the error
    /// of every call is its [`watch::Ending`].
    fn check(&self) -> Result<()> {
        match self.guard.ending() {
            Some(ending) => Err(Box::new(ending)),
            None => Ok(()),
        }
    }

    /// A step may read the list again and find the same.
    fn note(&mut self, note: String) {
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    fn note_once(&mut self, key: &'static str, note: impl Into<String>) {
        if self.told.insert(key) {
            self.notes.push(note.into());
        }
    }

    /// The app's windows, the main one first, then the topmost first.
    fn found(&mut self) -> Vec<Found> {
        let mut found = desktop::visible(self.desktop, &launch::pids(self.job));
        let still = |main: HWND| found.iter().position(|window| window.hwnd == main);
        let main = self.main.and_then(still).or_else(|| {
            let plain = |window: &Found| window.owner.is_none() && !window.tool;
            let position = |wanted: &dyn Fn(&Found) -> bool| found.iter().position(wanted);
            position(&|window| plain(window) && window.pid == self.root_pid)
                .or_else(|| position(&plain))
                .or_else(|| position(&|window| window.owner.is_none()))
                .or(if found.is_empty() { None } else { Some(0) })
        });
        if let Some(main) = main {
            let main = found.remove(main);
            found.insert(0, main);
        }
        self.main = found.first().map(|window| window.hwnd);
        let main = self.main.map_or(0, |main| main.0 as isize);
        self.main_window.store(main, SeqCst);
        found
    }

    /// A window of the app by its handle, or the main one.
    fn window(&mut self, handle: Option<isize>) -> Result<Found> {
        let mut found = self.found();
        let position = match handle {
            None if found.is_empty() => return Err(self.no_window()),
            None => 0,
            Some(handle) => found
                .iter()
                .position(|window| window.hwnd.0 as isize == handle)
                .ok_or_else(|| error(format!("the app has no window {handle}")))?,
        };
        Ok(found.swap_remove(position))
    }

    fn no_window(&mut self) -> Box<dyn std::error::Error + Send + Sync> {
        match launch::exit_code(self.process) {
            Some(code) if launch::pids(self.job).is_empty() => error(format!(
                "The app has exited with code {code} and has no window"
            )),
            _ => error("The app has no window that can be seen"),
        }
    }

    /// The controls of the last list that are in `window` and show text.
    fn texts_in(&self, window: HWND) -> Vec<Rect> {
        self.last
            .iter()
            .filter(|entry| entry.top == window && !entry.control.name.is_empty())
            .filter(|entry| {
                matches!(
                    entry.control.role.as_str(),
                    "text" | "button" | "checkbox" | "radio" | "link" | "tab"
                )
            })
            .map(|entry| entry.control.bounds)
            .collect()
    }

    /// The text that each control of `window` shows, and where.
    fn shown_in(&self, window: HWND) -> Shown {
        self.last
            .iter()
            .filter(|entry| entry.top == window && !entry.item.password)
            .filter(|entry| {
                matches!(
                    entry.control.role.as_str(),
                    "text" | "edit" | "document" | "button" | "checkbox" | "radio" | "link"
                )
            })
            .map(|entry| {
                let control = &entry.control;
                let text = format!("{}\n{}", control.name, control.state["value"]);
                (control.id.clone(), (text, control.bounds))
            })
            .collect()
    }

    /// A control with a window of its own that holds text, and shows none of
    /// it in the picture: an editor that draws past what Windows captures.
    fn empty_text_area(&self, window: HWND, raw: &picture::Raw) -> Option<String> {
        self.last
            .iter()
            .filter(|entry| entry.top == window && entry.item.hwnd != 0 && !entry.item.password)
            .filter(|entry| matches!(entry.control.role.as_str(), "pane" | "document" | "edit"))
            .find(|entry| {
                let text = entry.item.value.as_deref().unwrap_or(&entry.item.name);
                let bounds = entry.control.bounds;
                let inner = Rect::new(
                    bounds.x + 3,
                    bounds.y + 3,
                    bounds.width.saturating_sub(6),
                    bounds.height.saturating_sub(6),
                );
                text.trim().chars().count() >= 3 && raw.plain(inner)
            })
            .map(|entry| entry.control.id.clone())
    }

    fn read_controls(&mut self, limits: &Limits) -> Result<Vec<Control>> {
        let found = self.found();
        if found.is_empty() {
            return Err(self.no_window());
        }
        let start = Instant::now();
        let mut nodes = Vec::new();
        let mut drafts = Vec::new();
        let mut cut = false;
        // Where each node's window is, and the nearest window around it.
        let mut tops = Vec::new();
        for (index, window) in found.iter().enumerate() {
            let left = limits.time.saturating_sub(start.elapsed());
            if index >= 12 || (index > 0 && left < Duration::from_millis(100)) {
                cut = true;
                break;
            }
            let limits = Limits {
                time: left,
                count: limits.count.saturating_sub(nodes.len()).max(1),
                ..*limits
            };
            // One that hangs is found out about by the time it is silent. A
            // shorter silence is work, and the list is worth the wait.
            let asked = Instant::now();
            let mut answers = settle::answers(window.hwnd);
            while !answers && index == 0 && asked.elapsed() < SILENT && self.wanted.load(SeqCst) {
                // Windows may say at once that it hangs.
                std::thread::sleep(Duration::from_millis(20));
                answers = settle::answers(window.hwnd);
            }
            if !answers {
                if index == 0 {
                    return Err(error(NO_ANSWER));
                }
                cut = true;
                continue;
            }
            let mut tree = self.uia.read(window.hwnd, &limits);
            // An app that is busy takes messages and still gives UI Automation
            // no answer in time, for seconds. It is not hung, and its list is
            // not short: it is asked again, whole, until it has the time.
            let waits = index == 0 && limits.time >= Duration::from_secs(2);
            while waits
                && tree.cut
                && tree.late
                && start.elapsed() < BUSY
                && self.wanted.load(SeqCst)
                && settle::answers(window.hwnd)
            {
                std::thread::sleep(Duration::from_millis(250));
                let again = Limits {
                    time: limits.time.min(BUSY.saturating_sub(start.elapsed())),
                    ..limits
                };
                tree = self.uia.read(window.hwnd, &again);
            }
            cut |= tree.cut;
            let items: Vec<_> = tree.nodes.iter().map(|node| node.item.clone()).collect();
            let origin = [window.rect.left, window.rect.top];
            let handle = (index > 0).then_some(window.hwnd.0 as isize);
            let base = nodes.len();
            let others: Vec<isize> = found
                .iter()
                .filter(|other| other.hwnd != window.hwnd)
                .map(|other| other.hwnd.0 as isize)
                .collect();
            // What lies wholly outside the window cannot be seen, whatever the
            // app says: the rest of a page that scrolls, for one.
            let inside = |item: &Item| {
                let [left, top, right, bottom] = item.rect;
                let rect = window.rect;
                left < rect.right && right > rect.left && top < rect.bottom && bottom > rect.top
            };
            let mut chosen = controls::choose(&items, origin, handle, &others);
            if let (Some(focus), Some(active)) = thread_focus(window.thread)
                && active == window.hwnd
            {
                controls::mark_focus(&items, &mut chosen, focus.0 as isize);
            }
            for mut draft in chosen {
                let item = &items[draft.item];
                let in_menu = controls::open_menu(&items, item).is_some();
                if !inside(item) && !item.focused && !in_menu {
                    continue;
                }
                let rect = window.rect;
                draft.note_scroll(&items, [rect.left, rect.top, rect.right, rect.bottom]);
                draft.move_by(base);
                drafts.push(draft);
            }
            for node in tree.nodes {
                let around = node.item.parent.map(|parent| tops[base + parent]);
                let own = match node.item.hwnd {
                    // The mouse has to go to the menu, not to the bar it hangs from.
                    0 => controls::open_menu(&items, &node.item).unwrap_or(0),
                    own => own,
                };
                let hwnd = if own != 0 {
                    HWND(own as *mut _)
                } else {
                    around.map_or(window.hwnd, |(_, hwnd)| hwnd)
                };
                tops.push((window.hwnd, hwnd));
                nodes.push(node);
            }
        }
        // An open menu is told twice by some toolkits: below the entry that
        // opened it, and as the window that it is. The window is the one.
        let same = |one: &Item, other: &Item| {
            one.kind == other.kind && one.rect == other.rect && one.name == other.name
        };
        let twice: Vec<bool> = (0..drafts.len())
            .map(|index| {
                let item = &nodes[drafts[index].item].item;
                !item.name.is_empty()
                    && drafts[index + 1..].iter().any(|later| {
                        tops[later.item].0 != tops[drafts[index].item].0
                            && same(&nodes[later.item].item, item)
                    })
            })
            .collect();
        let mut twice = twice.into_iter();
        drafts.retain(|_| !twice.next().unwrap_or(false));
        self.cut = cut;
        if cut {
            self.note(
                "The app's controls took too long to read or are too many. The list is incomplete"
                    .into(),
            );
        }
        if drafts.is_empty() && !cut {
            self.note_once(
                "no controls",
                "The app tells Windows nothing about its controls, as some toolkits do: Java \
                 without its Access Bridge, Qt built without accessibility, or an app that draws everything itself. A step \
                 that names a control cannot work. type: and key: go to the window, and the \
                 picture shows what they did",
            );
        }
        let kept: Vec<usize> = drafts.iter().map(|draft| draft.item).collect();
        let rows: Vec<_> = drafts
            .iter()
            .map(|draft| {
                let row = &nodes[draft.row.filter(|&row| row != draft.item)?];
                Some((row.element.clone(), row.item.name.clone()))
            })
            .collect();
        let items: Vec<&Item> = nodes.iter().map(|node| &node.item).collect();
        let listed = self.names.assign(drafts, &items);
        let mut nodes: Vec<_> = nodes.into_iter().map(Some).collect();
        let new: Vec<Entry> = listed
            .iter()
            .zip(kept)
            .zip(rows)
            .filter_map(|((control, index), row)| {
                let node = nodes[index].take()?;
                let (top, hwnd) = tops[index];
                Some(Entry {
                    control: control.clone(),
                    item: node.item,
                    element: node.element,
                    row,
                    top,
                    hwnd,
                })
            })
            .collect();
        // What was read before is given back on a thread of its own.
        let old = std::mem::replace(&mut self.last, new);
        let_go(Box::new((old, nodes)));
        Ok(listed)
    }
}

/// Elements of an app that are no longer needed. To give one back, Windows
/// waits for the app, with no limit: 52 of them took 13 s while UniGetUI
/// loaded its lists. So that is done on a thread that may wait.
struct Old(Box<dyn std::any::Any>);
// The elements are of the free-threaded kind: any thread may let them go.
unsafe impl Send for Old {}

fn let_go(what: Box<dyn std::any::Any>) {
    static OLD: std::sync::OnceLock<Mutex<Sender<Old>>> = std::sync::OnceLock::new();
    let old = OLD.get_or_init(|| {
        let (old, given) = channel::<Old>();
        std::thread::spawn(move || {
            for what in given {
                drop(what);
            }
        });
        Mutex::new(old)
    });
    let _ = old
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .send(Old(what));
}

/// Whether a window takes messages now, for a thread that is on no desktop of
/// the app yet. Windows sends none from one desktop to another.
fn answers_on(desktop: isize, window: isize) -> bool {
    let window = HWND(window as *mut _);
    unsafe {
        // Without a window nothing can be said.
        !IsWindow(Some(window)).as_bool()
            || SetThreadDesktop(HDESK(desktop as *mut _)).is_err()
            || settle::answers_within(window, Duration::from_secs(1))
    }
}

fn desktop_name(desktop: HDESK) -> Option<String> {
    let mut name = [0u16; 128];
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        )
        .ok()?;
    }
    let end = name.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&name[..end]).ok()
}

/// The window of a thread that gets its keys, and its active window.
fn thread_focus(thread: u32) -> (Option<HWND>, Option<HWND>) {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_err() {
        return (None, None);
    }
    let real = |hwnd: HWND| (!hwnd.is_invalid()).then_some(hwnd);
    (real(info.hwndFocus), real(info.hwndActive))
}

/// The window whose menu or menu bar takes all keys of a thread, if one does.
fn menu_owner(thread: u32) -> Option<HWND> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetGUIThreadInfo(thread, &mut info) }.ok()?;
    info.flags
        .contains(GUI_INMENUMODE)
        .then_some(info.hwndMenuOwner)
}

impl Inner {
    fn windows(&mut self) -> Result<Vec<Window>> {
        self.check()?;
        let found = self.found();
        // The topmost window that is the active one of its thread.
        let foreground = found
            .iter()
            .skip(1)
            .chain(found.first())
            .find(|window| thread_focus(window.thread).1 == Some(window.hwnd))
            .map(|window| window.hwnd);
        Ok(found
            .iter()
            .map(|window| {
                let rect = window.rect;
                Window {
                    handle: window.hwnd.0 as isize,
                    title: window.title.clone(),
                    class: window.class.clone(),
                    bounds: Rect::new(
                        rect.left,
                        rect.top,
                        (rect.right - rect.left) as u32,
                        (rect.bottom - rect.top) as u32,
                    ),
                    foreground: foreground == Some(window.hwnd),
                    enabled: unsafe { IsWindowEnabled(window.hwnd) }.as_bool(),
                    behind: window.behind,
                    owner: window.owner.map(|owner| owner.0 as isize),
                }
            })
            .collect())
    }

    fn controls(&mut self) -> Result<(Vec<Control>, bool)> {
        self.check()?;
        let controls = self.read_controls(&Limits::default())?;
        Ok((controls, self.cut))
    }

    fn perform(&mut self, action: &Action) -> Result<()> {
        self.check()?;
        self.settled = None;
        self.steps += 1;
        self.harm
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .step = format!("step {} ({action})", self.steps);
        let done = self.act(action);
        // Before the next step: what this one did to the user's desktop.
        self.guard.look_now();
        self.check()?;
        done
    }

    fn picture(&mut self, window: Option<isize>) -> Result<Shot> {
        self.check()?;
        let own = window.is_some();
        let window = self.window(window)?;
        if !unsafe { IsWindow(Some(window.hwnd)) }.as_bool() {
            return Err(error("the window has closed"));
        }
        if !settle::answers(window.hwnd) {
            return Err(error(NO_ANSWER));
        }
        let raw = picture::capture(window.hwnd)?;
        let client = picture::client_area(window.hwnd);
        let mut trust = picture::judge(&raw, client, &self.texts_in(window.hwnd));
        let mut renderer = None;
        if let Some(client) = client
            && trust.is_good()
        {
            // What Windows draws for the app came out. Did what the app draws?
            let controls: Vec<Rect> = desktop::children(window.hwnd)
                .iter()
                .map(|child| {
                    Rect::new(
                        child.left - window.rect.left,
                        child.top - window.rect.top,
                        (child.right - child.left).max(0) as u32,
                        (child.bottom - child.top).max(0) as u32,
                    )
                })
                .collect();
            if raw.flat_around(client, &controls) {
                renderer = picture::renderer(window.pid);
            }
            if let Some(renderer) = renderer {
                trust = Trust::Partial(format!(
                    "what the app draws itself is missing: around its native controls the \
                     window is one colour, and the app draws with {renderer}"
                ));
            } else if let Some(id) = self.empty_text_area(window.hwnd, &raw) {
                renderer = picture::renderer(window.pid);
                trust = Trust::Partial(format!(
                    "{id} has text, and its place in the picture is empty: the app draws it \
                     in a way that Windows cannot capture while it is out of sight"
                ));
            }
        } else if !trust.is_good() {
            renderer = picture::renderer(window.pid);
        }
        // A text that changed must have changed its place in the picture. If
        // no such place did, the picture is from before.
        let shown = self.shown_in(window.hwnd);
        if trust.is_good()
            && let Some((before, texts)) = self.shots.get(&(window.hwnd.0 as isize))
        {
            let mut changed = shown.iter().filter_map(|(id, (text, bounds))| {
                let (old, place) = texts.get(id)?;
                (old != text && place == bounds && bounds.width >= 8 && bounds.height >= 8)
                    .then_some(*bounds)
            });
            if let Some(first) = changed.next()
                && raw.same_in(before, first)
                && changed.all(|bounds| raw.same_in(before, bounds))
            {
                trust = Trust::Stale;
            }
        }
        let copy = picture::Raw {
            bgra: raw.bgra.clone(),
            ..raw
        };
        self.shots.insert(window.hwnd.0 as isize, (copy, shown));
        if !trust.is_good() && trust != Trust::Stale {
            let (what, advice) = match renderer {
                Some("WPF") => (
                    "WPF draws with the graphics card, past what Windows can capture while \
                     the app is out of sight",
                    "A test build that sets RenderOptions.ProcessRenderMode = \
                     RenderMode.SoftwareOnly when it starts gives true pictures",
                ),
                Some(_) => (
                    "A Direct2D window target draws past what Windows can capture while the \
                     app is out of sight",
                    "For true pictures, build the winstage library into a test build of the app",
                ),
                None => (
                    "Windows could not capture what this app draws while it is out of sight",
                    "For true pictures, build the winstage library into a test build of the app",
                ),
            };
            self.note_once(
                "picture",
                format!("{what}. Controls and actions work all the same. {advice}"),
            );
        }
        let frame = match own {
            true => raw.into_frame_over_others(window.hwnd)?,
            false => raw.into_frame()?,
        };
        Ok(Shot { frame, trust })
    }

    fn settle(&mut self, limit: Duration) -> Result<bool> {
        self.check()?;
        let settled = self.wait_until_ready(limit)?;
        self.check()?;
        Ok(settled)
    }

    fn notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
}

/// How long the controls of an app are asked for again while it is busy.
const BUSY: Duration = Duration::from_secs(12);
const NO_ANSWER: &str = "The app does not answer. It may be busy, or it hangs";

/// The most that each call may take, with the wait for the one before it. An
/// app that hangs takes less: see [`calls`].
pub mod limits {
    use std::time::Duration;

    pub const WINDOWS: Duration = Duration::from_secs(2);
    /// Twelve seconds of asking again, a last read of five, and a margin.
    pub const CONTROLS: Duration = Duration::from_secs(19);
    /// An action through UI Automation waits two seconds before it acts, and
    /// one step can need three of them. It may read the controls before.
    pub const PERFORM: Duration = Duration::from_secs(25);
    pub const PICTURE: Duration = Duration::from_secs(4);
    /// On top of what the caller gives the app to come to rest.
    pub const SETTLE: Duration = Duration::from_secs(3);
    pub const NOTES: Duration = Duration::from_secs(1);
    pub const LOOK: Duration = Duration::from_secs(4);
}

/// Any app, from outside. See [`Way`] for what it can do.
pub struct Outside {
    /// To the thread that does the work. `None` once it is told to end.
    calls: Option<Calls<Inner>>,
    worker: Option<JoinHandle<()>>,
    process: HANDLE,
    cut: bool,
    notes: Vec<String>,
    harm: Arc<Mutex<Harm>>,
    /// Dropped last: ends the app and removes its desktop.
    app: Option<App>,
}

// Its handles are numbers that any thread may use, and the rest is on the worker.
unsafe impl Send for Outside {}

impl Outside {
    /// Start an app out of sight. Call [`Way::settle`] next: it waits for the
    /// first window.
    ///
    /// An error, and no app, when the user's desktop cannot be read to watch
    /// it during the run.
    ///
    /// The app gets a new desktop here. So the calling process is not on it,
    /// and most likely on the user's: the threads that UI Automation and COM
    /// make in this process then start on the user's desktop, and this
    /// module cannot move them. That protection has only a process that was
    /// itself started on the app's desktop and uses [`Outside::attach_from`].
    pub fn open(exe: &Path, args: &[OsString], start: &Start) -> Result<Self> {
        let before = State::read()?;
        let app = App::start(exe, args, start)?;
        let mut outside =
            Self::attach_from(app.job(), app.process(), app.pid, app.desktop(), before)?;
        outside.notes.extend(app.notes.iter().cloned());
        outside.app = Some(app);
        Ok(outside)
    }

    /// For an app that the caller started in `job` on `desktop` and keeps.
    /// The handles must stay open while this lives.
    ///
    /// Better is [`Outside::attach_from`], with the user's desktop as it was
    /// before the app started. This one can only tell what changes from now on.
    pub fn attach(job: HANDLE, process: HANDLE, pid: u32, desktop: HDESK) -> Result<Self> {
        Self::attach_from(job, process, pid, desktop, State::read()?)
    }

    /// As [`Outside::attach`]. `before` is [`watch::State::read`] from before
    /// the app started. When that read fails, do not start the app.
    pub fn attach_from(
        job: HANDLE,
        process: HANDLE,
        pid: u32,
        desktop: HDESK,
        before: State,
    ) -> Result<Self> {
        let harm = Arc::new(Mutex::new(Harm::default()));
        let found = harm.clone();
        let (ready, started) = channel::<std::result::Result<(), String>>();
        let main_window = Arc::new(AtomicIsize::new(0));
        let (calls, work) = {
            let (main, desktop) = (main_window.clone(), desktop.0 as isize);
            Calls::new(move || answers_on(desktop, main.load(SeqCst)), SILENT)
        };
        let wanted = calls.wanted();
        let handles = (job.0 as isize, process.0 as isize, desktop.0 as isize);
        let worker = std::thread::spawn(move || {
            let (job, process, desktop) = handles;
            let inner = Inner::new(
                HANDLE(job as *mut _),
                HANDLE(process as *mut _),
                pid,
                HDESK(desktop as *mut _),
                before,
                found,
                main_window,
            );
            let mut inner = match inner {
                Ok(inner) => inner,
                Err(cause) => {
                    let _ = ready.send(Err(cause.to_string()));
                    return;
                }
            };
            inner.wanted = wanted;
            let _ = ready.send(Ok(()));
            work.run(&mut inner);
            // Nobody waits for a busy app at the end.
            let_go(Box::new(std::mem::take(&mut inner.last)));
        });
        match started.recv() {
            Ok(Ok(())) => {}
            Ok(Err(cause)) => return Err(error(cause)),
            Err(_) => return Err(error("the way into the app could not start")),
        }
        Ok(Self {
            calls: Some(calls),
            worker: Some(worker),
            process,
            cut: false,
            notes: Vec::new(),
            harm,
            app: None,
        })
    }

    /// Ends the way, and the app if [`Outside::open`] started it. Says why
    /// the guard ended the run, if it did: also what it found only now, in
    /// its last look after the app has ended. Dropping does the same and
    /// prints it.
    ///
    /// A caller that keeps the app calls this before it ends the app: open
    /// menus are closed here first.
    pub fn finish(&mut self) -> Option<Ending> {
        if self.calls.is_some() && !self.stuck() {
            let _ = self.call(Duration::from_secs(1), |inner| {
                inner.close_menus();
                Ok(())
            });
        }
        // The app goes before the worker. That also frees a call it still holds.
        if let Some(app) = &self.app {
            let _ = unsafe { TerminateJobObject(app.job(), 1) };
            let start = Instant::now();
            while !launch::pids(app.job()).is_empty() && start.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let free = self.app.is_some() || !self.stuck();
        self.calls = None;
        if let Some(worker) = self.worker.take()
            && free
        {
            // Its guard looks at the user's desktop once more as it ends.
            let _ = worker.join();
        }
        self.harm
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .tell()
    }

    /// [`Outside::finish`], with the ending in words.
    pub fn end(&mut self) -> Option<String> {
        self.finish().map(|ending| ending.to_string())
    }

    /// The windows of the user's desktop as the guard knew them at its end:
    /// those from before the app, and those that the person has opened since.
    pub fn seen_windows(&self) -> Option<BTreeMap<isize, watch::Seen>> {
        let harm = self.harm.lock().unwrap_or_else(|error| error.into_inner());
        harm.windows.clone()
    }

    /// Why the guard ended the run, if it did. Asks nothing of the app.
    pub fn ending(&self) -> Option<Ending> {
        self.harm
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .ending()
    }

    /// Tells the guard which step is the last one from now on, in the
    /// caller's words, such as `step 3 (click:ok)`. For steps that do not go
    /// through [`Way::perform`], which names its own. What the guard finds
    /// is then said to be noticed after this step.
    ///
    /// Call it just before the step, and [`Outside::look_now`] after it.
    pub fn step(&mut self, name: &str) {
        self.harm
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .step = name.into();
    }

    /// Waits for a whole look of the guard at the user's desktop that began
    /// after this call: about 50 ms. So what the last step changed is found
    /// before the next one starts, and not blamed on it. The error is the
    /// [`watch::Ending`], also when no look came in time.
    pub fn look_now(&mut self) -> Result<()> {
        self.call(limits::LOOK, |inner| {
            inner.guard.look_now();
            inner.check()
        })
    }

    /// [`Way::picture`] of a window beside the main one, in the time that is left.
    pub fn picture_within(&mut self, window: isize, limit: Duration) -> Result<Shot> {
        self.call(limit, move |inner| inner.picture(Some(window)))
    }

    /// A call from before has not come back: the app holds it.
    fn stuck(&self) -> bool {
        self.calls.as_ref().is_some_and(Calls::stuck)
    }

    /// Do `what` on the worker, and give up waiting after `limit`.
    fn call<T: Send + 'static>(
        &mut self,
        limit: Duration,
        what: impl FnOnce(&mut Inner) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        match &mut self.calls {
            Some(calls) => calls.call(limit, what),
            None => Err(error("the way into the app has ended")),
        }
    }
}

impl Way for Outside {
    fn windows(&mut self) -> Result<Vec<Window>> {
        self.call(limits::WINDOWS, Inner::windows)
    }

    fn controls(&mut self) -> Result<Vec<Control>> {
        let (controls, cut) = self.call(limits::CONTROLS, Inner::controls)?;
        self.cut = cut;
        Ok(controls)
    }

    fn is_cut(&self) -> bool {
        self.cut
    }

    fn perform(&mut self, action: &Action) -> Result<()> {
        let action = action.clone();
        self.call(limits::PERFORM, move |inner| inner.perform(&action))
    }

    fn picture(&mut self, window: Option<isize>) -> Result<Shot> {
        self.call(limits::PICTURE, move |inner| inner.picture(window))
    }

    fn settle(&mut self, limit: Duration) -> Result<bool> {
        self.call(limit + limits::SETTLE, move |inner| inner.settle(limit))
    }

    fn notes(&mut self) -> Vec<String> {
        let mut notes = std::mem::take(&mut self.notes);
        if let Ok(more) = self.call(limits::NOTES, |inner| Ok(inner.notes())) {
            notes.extend(more);
        }
        notes
    }

    fn exited(&mut self) -> Option<u32> {
        launch::exit_code(self.process)
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        let told = self
            .harm
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .told;
        if let Some(harm) = self.end()
            && !told
        {
            // Nobody is left to return it to, and it must not be lost.
            eprintln!("winstage: {harm}");
        }
    }
}
