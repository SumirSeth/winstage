//! Doing a step from outside: through a UI Automation pattern where the
//! control offers one, and as posted messages where it does not.
//!
//! Nothing here is real input. The cursor and the keyboard of the person at
//! the PC are never used, and no window is brought to the front.
//!
//! Every call into UI Automation is made on the thread that is attached to
//! the app's desktop, and on no other. An action through UI Automation takes
//! two seconds from that thread and a moment from a thread on the user's
//! desktop. The likely reason: it first tries to bring the window to the
//! front, and where the calling thread is decides on which desktop. So the
//! two seconds are paid, and a click goes as a message wherever a control
//! takes one: a native control, a menu of Windows' own kind, and an entry of
//! a menu that the app draws. Other controls that an app draws do not all
//! take the messages of a mouse: the tab button of Windows Terminal does not.

use std::time::{Duration, Instant};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        Graphics::Gdi::ScreenToClient,
        System::{
            StationsAndDesktops::GetThreadDesktop,
            Threading::{AttachThreadInput, GetCurrentThreadId},
        },
        UI::{Accessibility::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::BSTR,
};
use winstage::{Action, Result};

use crate::way;

use super::{
    Entry, Inner, controls, desktop,
    desktop::Found,
    desktop_name, error, launch, menu_owner, picture, settle, thread_focus,
    uia::{Item, Limits},
};

/// A click that a button's own window takes, wherever the cursor is.
const BM_CLICK: u32 = 0x00F5;
/// Selects a part of the text in a text box, or all of it.
const EM_SETSEL: u32 = 0x00B1;
/// The class of the window of a menu.
const MENU: &str = "#32768";
/// Asks the window of a menu for the menu it shows.
const MN_GETHMENU: u32 = 0x01E1;
/// The answer of UI Automation when the app did not return in time.
const TIMED_OUT: i32 = 0x8013_1505_u32 as i32;

fn post(hwnd: HWND, message: u32, w: usize, l: isize) -> Result<()> {
    unsafe { PostMessageW(Some(hwnd), message, WPARAM(w), LPARAM(l))? };
    Ok(())
}

fn point(x: i32, y: i32) -> isize {
    (i32::from(y as i16) << 16 | i32::from(x as u16)) as isize
}

/// The middle of `rect`, which is on the desktop, as the window counts.
fn middle(hwnd: HWND, rect: [i32; 4]) -> isize {
    let mut at = POINT {
        x: (rect[0] + rect[2]) / 2,
        y: (rect[1] + rect[3]) / 2,
    };
    let _ = unsafe { ScreenToClient(hwnd, &mut at) };
    point(at.x, at.y)
}

/// Mouse messages at the middle of `rect`, which is on the desktop.
fn mouse(hwnd: HWND, rect: [i32; 4], down: bool, up: bool) -> Result<()> {
    let at = middle(hwnd, rect);
    post(hwnd, WM_MOUSEMOVE, 0, at)?;
    if down {
        post(hwnd, WM_LBUTTONDOWN, 1, at)?;
    }
    if up {
        post(hwnd, WM_LBUTTONUP, 0, at)?;
    }
    Ok(())
}

/// Two clicks. Windows makes the second one a message of its own, for a window
/// whose class asks for that.
fn double_click(hwnd: HWND, rect: [i32; 4]) -> Result<()> {
    mouse(hwnd, rect, true, true)?;
    wait_for(hwnd);
    let style = unsafe { GetClassLongW(hwnd, GCL_STYLE) };
    let second = match style & CS_DBLCLKS.0 {
        0 => WM_LBUTTONDOWN,
        _ => WM_LBUTTONDBLCLK,
    };
    let at = middle(hwnd, rect);
    post(hwnd, second, 1, at)?;
    post(hwnd, WM_LBUTTONUP, 0, at)
}

/// Where a click on this control goes: anywhere on it, except on a row of a
/// list with columns. Only its icon and its first text take a click there,
/// unless the list says that the whole row does.
fn clicked_part(entry: &Entry) -> [i32; 4] {
    const LVM_GETEXTENDEDLISTVIEWSTYLE: u32 = 0x1037;
    const LVS_REPORT: i32 = 1;
    const LVS_TYPEMASK: i32 = 3;
    const LVS_EX_CHECKBOXES: usize = 0x4;
    const LVS_EX_FULLROWSELECT: usize = 0x20;
    let [left, top, right, bottom] = entry.item.rect;
    let row = matches!(entry.item.kind, controls::LIST_ITEM | controls::DATA_ITEM);
    let class = desktop::class_of(entry.hwnd).to_ascii_lowercase();
    if !row || !class.contains("syslistview32") {
        return entry.item.rect;
    }
    let style = unsafe { GetWindowLongW(entry.hwnd, GWL_STYLE) };
    if style & LVS_TYPEMASK != LVS_REPORT {
        return entry.item.rect;
    }
    let mut extended = 0;
    unsafe {
        SendMessageTimeoutW(
            entry.hwnd,
            LVM_GETEXTENDEDLISTVIEWSTYLE,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut extended),
        );
    }
    if extended & LVS_EX_FULLROWSELECT != 0 {
        return entry.item.rect;
    }
    // As wide as high is the icon, or the first letters.
    let height = bottom - top;
    let box_ = if extended & LVS_EX_CHECKBOXES != 0 {
        height
    } else {
        0
    };
    let start = (left + box_).min(right - 1);
    [start, top, (start + height).min(right), bottom]
}

/// Returns when the window's thread has taken what was sent before, or does
/// not answer.
fn wait_for(hwnd: HWND) {
    for _ in 0..2 {
        let mut result = 0;
        unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_NULL,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                500,
                Some(&mut result),
            );
        }
    }
}

impl Inner {
    pub(super) fn act(&mut self, action: &Action) -> Result<()> {
        self.leave_hidden_window();
        if matches!(
            action,
            Action::Click(_) | Action::DoubleClick(_) | Action::Focus(_) | Action::Set { .. }
        ) {
            self.front = self.front_window();
        }
        match action {
            Action::Click(id) => {
                let index = self.usable_entry(id)?;
                let found = self.found();
                let entry = self.last[index].clone();
                let entry = &entry;
                let top = entry.top;
                self.target = Some(entry.item.runtime.clone());
                self.moved = None;
                // A menu of Windows' own kind is worked with the messages
                // that the keyboard would cause. It opens for nothing else
                // while the app is out of sight.
                match native_menu(entry, &found)? {
                    Some(Native::Bar { window, menu, ways }) => {
                        let is_open = |inner: &mut Self| {
                            let found = inner.found();
                            let menus = found.iter().filter(|window| window.class == MENU);
                            menus
                                .into_iter()
                                .any(|window| shown_menu(window.hwnd) == menu)
                        };
                        if is_open(self) {
                            return Ok(());
                        }
                        // Another one would keep this one from opening.
                        self.close_menus();
                        let id = entry.control.id.clone();
                        for open in ways {
                            open.post(window)?;
                            let start = Instant::now();
                            while start.elapsed() < Duration::from_millis(600) {
                                if is_open(self) {
                                    return Ok(());
                                }
                                std::thread::sleep(Duration::from_millis(20));
                            }
                            post(window, WM_CANCELMODE, 0, 0)?;
                            wait_for(window);
                            // Not the one that was asked for, if any.
                            self.close_menus();
                        }
                        return Err(error(format!(
                            "{id} did not open. The app's menu bar did not take the step \
                             while the app is out of sight"
                        )));
                    }
                    Some(Native::Command { window, id }) => {
                        post(window, WM_CANCELMODE, 0, 0)?;
                        wait_for(window);
                        post(window, WM_COMMAND, id as usize, 0)?;
                        wait_for(window);
                        return Ok(());
                    }
                    None => {}
                }
                // A menu or a list that was asked to open must be open now.
                // Some apps close it again at once when they are not in front.
                let opened = |inner: &Self| {
                    let is_open = || {
                        let now = inner.uia.refresh(&entry.element);
                        !now.is_ok_and(|now| now.expanded == Some(0))
                    };
                    let start = Instant::now();
                    loop {
                        if is_open() {
                            std::thread::sleep(Duration::from_millis(50));
                            wait_for(top);
                            if is_open() {
                                return true;
                            }
                        }
                        if start.elapsed() > Duration::from_millis(300) {
                            return false;
                        }
                        std::thread::sleep(Duration::from_millis(30));
                    }
                };
                let by_mouse = drawn_menu_entry(entry) && entry.item.enabled;
                // To open what is closed needs no such care: it cannot act twice.
                let opens = entry.item.expanded == Some(0);
                let before = (by_mouse && !opens).then(|| {
                    // What lights up under the mouse is no answer to the click.
                    let _ = mouse(entry.hwnd, entry.item.rect, false, false);
                    wait_for(top);
                    self.trace(entry)
                });
                let mut expanded = click(entry, by_mouse)?;
                wait_for(top);
                // The messages of a mouse did nothing if a command is still
                // shown: a menu closes when one of its commands is taken.
                // Then the entry is asked.
                let still_shown = |inner: &Self| {
                    let start = Instant::now();
                    loop {
                        let gone = !unsafe { IsWindowVisible(entry.hwnd) }.as_bool()
                            || match inner.uia.refresh(&entry.element) {
                                Ok(now) => {
                                    (now.offscreen && !entry.item.offscreen)
                                        || now.rect[2] <= now.rect[0]
                                        || now.rect[3] <= now.rect[1]
                                }
                                Err(_) => true,
                            };
                        if gone {
                            return false;
                        }
                        if start.elapsed() > Duration::from_millis(400) {
                            return true;
                        }
                        std::thread::sleep(Duration::from_millis(30));
                    }
                };
                let ignored = by_mouse && entry.item.expanded.is_none() && still_shown(self);
                // Only if the app has not moved at all. A step never acts twice.
                if ignored && let Some(before) = before {
                    match reaction(before.as_ref(), self.trace(entry).as_ref()) {
                        Some(true) => {}
                        Some(false) => {
                            expanded = click(entry, false)?;
                            wait_for(top);
                        }
                        None => {
                            return Err(error(format!(
                                "{} was clicked, and its menu is still open. Whether the app \
                                 took the click cannot be told, so it was not clicked again. \
                                 Look at what the app shows",
                                entry.control.id
                            )));
                        }
                    }
                }
                let expand_too = |inner: &Self| {
                    by_mouse && expand(entry) && {
                        wait_for(top);
                        opened(inner)
                    }
                };
                if expanded && !opened(self) && !expand_too(self) {
                    return Err(error(format!(
                        "{} did not open. Some apps close their menus at once while they \
                         are out of sight. Then what is in them cannot be reached",
                        entry.control.id
                    )));
                }
            }
            // UI Automation knows no double click, so these are messages for
            // every control.
            Action::DoubleClick(id) => {
                let index = self.usable_entry(id)?;
                let entry = &self.last[index];
                if !entry.item.enabled {
                    return Err(error(format!("{} is disabled", entry.control.id)));
                }
                let top = entry.top;
                self.target = Some(entry.item.runtime.clone());
                self.moved = None;
                double_click(entry.hwnd, clicked_part(entry))?;
                wait_for(top);
            }
            Action::Hover(id) | Action::MouseDown(id) => {
                let entry = self.usable_entry(id)?;
                let entry = &self.last[entry];
                mouse(
                    entry.hwnd,
                    entry.item.rect,
                    matches!(action, Action::MouseDown(_)),
                    false,
                )?;
                wait_for(entry.top);
            }
            Action::Focus(id) => {
                let index = self.usable_entry(id)?;
                let entry = &self.last[index];
                let role = entry.control.role.as_str();
                let id = &entry.control.id;
                if !entry.item.enabled {
                    return Err(error(format!("{id} is disabled and takes no focus")));
                }
                if !entry.item.focusable && NO_FOCUS.contains(&role) {
                    // A label and its field often share a name.
                    let name = entry.control.name.to_lowercase();
                    let meant = self.last.iter().find(|other| {
                        other.top == entry.top
                            && other.item.focusable
                            && other.item.enabled
                            && !name.is_empty()
                            && other.control.name.to_lowercase() == name
                    });
                    let meant = match meant {
                        Some(meant) => format!(" Did you mean {}?", meant.control.id),
                        None => String::new(),
                    };
                    return Err(error(format!(
                        "{id} is {} and takes no focus.{meant}",
                        a(role)
                    )));
                }
                // A control with a window of its own gets its keys directly.
                if let Err(cause) = unsafe { entry.element.SetFocus() }
                    && (entry.item.hwnd == 0 || !entry.item.focusable)
                {
                    return Err(error(format!(
                        "{id} cannot take the focus: {}",
                        cause.message()
                    )));
                }
                let top = entry.top;
                self.target = Some(entry.item.runtime.clone());
                self.moved = None;
                wait_for(top);
            }
            Action::Type(text) => self.type_text(text)?,
            Action::Set { id, text } => self.set_text(id, text)?,
            Action::Key(name) => {
                let (modifiers, key) = combination(name)?;
                if !modifiers.is_empty() {
                    self.leave_menu(name)?;
                }
                let hwnd = match &self.moved {
                    Some(moved) => {
                        let before = moved.window;
                        self.key_window_since(before)?
                    }
                    None => {
                        self.refresh_target()?;
                        self.key_window()?
                    }
                };
                self.refuse_blocked("the control that has the keys", hwnd)?;
                if !modifiers.is_empty() && is_wpf(hwnd) {
                    return Err(error(format!(
                        "a WPF app does not see Ctrl, Shift or Alt while it is out of sight. \
                         It would take key:{name} without them, so it was not sent"
                    )));
                }
                if !modifiers.is_empty() && self.hidden_window().is_some() {
                    return Err(error(format!(
                        "no window took key:{name}: the app's active window is hidden or \
                         disabled, and no other one could be made active"
                    )));
                }
                let moves = moves_focus(&modifiers, key);
                let focus = self.key_window_of_app();
                let from = match moves {
                    true => self.field_with_focus(key == VK_TAB)?,
                    false => None,
                };
                press(hwnd, &modifiers, key)?;
                wait_for(hwnd);
                if moves {
                    self.moved = Some(Moved {
                        key: name.clone(),
                        window: hwnd,
                        focus,
                        from,
                    });
                }
            }
            Action::Scroll { dx, dy } => {
                self.refresh_target()?;
                let window = self.window(None)?;
                let (hwnd, rect) = match self.target_entry() {
                    Some(entry) => (entry.hwnd, entry.item.rect),
                    None => {
                        let rect = window.rect;
                        (window.hwnd, [rect.left, rect.top, rect.right, rect.bottom])
                    }
                };
                self.refuse_blocked("what would scroll", hwnd)?;
                // The wheel's position is on the desktop.
                let at = point((rect[0] + rect[2]) / 2, (rect[1] + rect[3]) / 2);
                for (delta, wheel) in [(*dx, WM_MOUSEHWHEEL), (*dy, WM_MOUSEWHEEL)] {
                    if delta != 0 {
                        let delta = delta.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
                        post(hwnd, wheel, usize::from(delta as u16) << 16, at)?;
                    }
                }
                wait_for(hwnd);
            }
            Action::Resize { width, height } => {
                let window = self.window(None)?;
                let flags = SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS;
                // The size a person sees. Windows counts a margin on top.
                let width = *width as i32 + window.margin[0];
                let height = *height as i32 + window.margin[1];
                unsafe { SetWindowPos(window.hwnd, None, 0, 0, width, height, flags)? };
                wait_for(window.hwnd);
            }
            _ => return Err(error(format!("{action} cannot be done from outside"))),
        }
        Ok(())
    }

    /// The active window of the app if it can take no key: a dialog that was
    /// hidden and not closed, or a window that is disabled. `None` if one of the
    /// app's windows is active as it should be, or none is.
    fn hidden_window(&self) -> Option<HWND> {
        let found = desktop::visible(self.desktop, &launch::pids(self.job));
        let mut active = found
            .iter()
            .filter_map(|window| thread_focus(window.thread).1)
            .peekable();
        let first = *active.peek()?;
        (!active.any(takes_input)).then_some(first)
    }

    /// Makes another window of the app active if the active one is hidden or
    /// disabled. Windows does that itself only for an app in front. Without it,
    /// menus and shortcuts would go to a dialog that is no longer there.
    ///
    /// This is the active window of the app's own thread, not the window in
    /// front. The thread here is attached to the app's desktop, and Windows
    /// joins the input of two threads only if they are on the same one. If
    /// anything about that is in doubt, nothing is done.
    fn leave_hidden_window(&mut self) {
        let Some(hidden) = self.hidden_window() else {
            return;
        };
        let pids = launch::pids(self.job);
        let found = desktop::visible(self.desktop, &pids);
        // It would close.
        if found.iter().any(|window| window.class == MENU) {
            return;
        }
        // As Windows chooses: the owner, or else the topmost one.
        let owner = unsafe { GetWindow(hidden, GW_OWNER) }.ok();
        let plain = |window: &&Found| {
            let style = unsafe { GetWindowLongW(window.hwnd, GWL_EXSTYLE) } as u32;
            takes_input(window.hwnd) && !window.tool && style & WS_EX_NOACTIVATE.0 == 0
        };
        let next = found
            .iter()
            .filter(plain)
            .find(|window| Some(window.hwnd) == owner)
            .or_else(|| found.iter().find(plain));
        let Some(next) = next.map(|window| window.hwnd) else {
            return;
        };
        if !settle::answers(next) {
            return;
        }
        let own = unsafe { GetCurrentThreadId() };
        let (pid, thread) = desktop::owner_of(next);
        let name = |thread: u32| desktop_name(unsafe { GetThreadDesktop(thread) }.ok()?);
        let here = desktop_name(self.desktop);
        let apart = here.as_deref().is_some_and(|name| name != "Default");
        if !apart || !pids.contains(&pid) || name(own) != here || name(thread) != here {
            return;
        }
        unsafe {
            if AttachThreadInput(own, thread, true).as_bool() {
                let _ = SetActiveWindow(next);
                let _ = AttachThreadInput(own, thread, false);
            }
        }
        wait_for(next);
    }

    /// Fails if a dialog blocks the window: a person could not do it either.
    fn refuse_blocked(&mut self, what: &str, hwnd: HWND) -> Result<()> {
        let top = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if unsafe { IsWindowEnabled(top) }.as_bool() {
            return Ok(());
        }
        match way::refusal(what, &self.windows()?, top.0 as isize) {
            Some(refusal) => Err(error(refusal)),
            None => Ok(()),
        }
    }

    /// The control for a step that a person does with the mouse or the keys.
    fn usable_entry(&mut self, wanted: &str) -> Result<usize> {
        let index = self.entry(wanted)?;
        let entry = &self.last[index];
        let (id, top) = (entry.control.id.clone(), entry.top);
        self.refuse_blocked(&id, top)?;
        Ok(index)
    }

    /// What the app shows now. `None` if it cannot be seen.
    fn trace(&mut self, entry: &Entry) -> Option<Trace> {
        let found = self.found();
        let main = found.first()?.hwnd;
        let mut trace = Trace {
            item: self.uia.refresh(&entry.element).ok(),
            windows: found
                .iter()
                .map(|window| {
                    let rect = window.rect;
                    let rect = [rect.left, rect.top, rect.right, rect.bottom];
                    (window.hwnd.0 as isize, rect, window.title.clone())
                })
                .collect(),
            tiles: Vec::new(),
            whole: true,
        };
        for window in [main, entry.top] {
            let raw = picture::capture(window).ok()?;
            trace.whole &= picture::judge(&raw, picture::client_area(window), &[]).is_good();
            let mut tiles = raw.tiles();
            if window == main && tiles.len() == self.repeats.len() {
                // What never stops changing says nothing.
                for (tile, _) in tiles.iter_mut().zip(&self.repeats).filter(|(_, on)| **on) {
                    *tile = 0;
                }
            }
            trace.tiles.push(tiles);
        }
        Some(trace)
    }

    /// Ends the menus that are open. While a menu is open, Windows lets no
    /// other window come to the front, and that must not outlive the app.
    pub(super) fn close_menus(&mut self) {
        let open = |inner: &mut Self| inner.found().iter().any(|window| window.class == MENU);
        if !open(self) {
            return;
        }
        for window in self.found() {
            if window.class != MENU {
                let _ = post(window.hwnd, WM_CANCELMODE, 0, 0);
            }
        }
        let start = Instant::now();
        while open(self) && start.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ends the hold of a menu on the keyboard: it would take a shortcut and do
    /// nothing with it. A menu bar still has it after Escape has closed its menu.
    fn leave_menu(&mut self, name: &str) -> Result<()> {
        let held = |inner: &mut Self| {
            let found = inner.found();
            found.iter().find_map(|window| menu_owner(window.thread))
        };
        let Some(owner) = held(self) else {
            return Ok(());
        };
        post(owner, WM_CANCELMODE, 0, 0)?;
        let start = Instant::now();
        while held(self).is_some() {
            if start.elapsed() > Duration::from_millis(500) {
                return Err(error(format!(
                    "no window took key:{name}: a menu of the app has the keyboard, and did not \
                     let go of it. Send key:Escape first"
                )));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        wait_for(owner);
        // Not done before the step if a menu was open.
        self.leave_hidden_window();
        Ok(())
    }

    /// The control an ID, an automation ID or a name stands for, as it is now.
    ///
    /// The step before may have moved it, enabled it or put another one in its
    /// place. Asking this one control takes a few milliseconds. The whole list
    /// is read again only if the answer is not about the same control, and for
    /// a name, since another control may have it too by now.
    fn entry(&mut self, wanted: &str) -> Result<usize> {
        let known = self
            .last
            .iter()
            .position(|entry| entry.control.id == wanted);
        if let Some(index) = known
            && self.refresh(index)
        {
            return Ok(index);
        }
        let listed = self.read_controls(&Limits::default())?;
        let index = controls::find(&listed, wanted).map_err(error)?;
        let entry = &self.last[index];
        if !unsafe { IsWindow(Some(entry.top)) }.as_bool() {
            return Err(error(format!(
                "{wanted} was in a window that has closed. Look again"
            )));
        }
        Ok(index)
    }

    /// Asks one control for its place and state. False if it is gone, or no
    /// longer the one it was in the list.
    fn refresh(&mut self, index: usize) -> bool {
        let entry = &self.last[index];
        if !unsafe { IsWindowVisible(entry.top) }.as_bool() {
            return false;
        }
        if let Some((row, name)) = &entry.row
            && !self.uia.refresh(row).is_ok_and(|row| row.name == *name)
        {
            return false;
        }
        let Ok(now) = self.uia.refresh(&entry.element) else {
            return false;
        };
        if !is_still(&entry.item, &now) {
            return false;
        }
        let entry = &mut self.last[index];
        entry.item = Item {
            runtime: std::mem::take(&mut entry.item.runtime),
            depth: entry.item.depth,
            parent: entry.item.parent,
            ..now
        };
        true
    }

    /// Before a step that names no control: the one it is for, as it is now.
    fn refresh_target(&mut self) -> Result<()> {
        let chosen = self
            .target
            .as_ref()
            .and_then(|target| self.last.iter().position(|e| e.item.runtime == *target));
        let index = chosen.or_else(|| self.last.iter().position(|entry| entry.item.focused));
        let fresh = index.is_some_and(|index| {
            self.refresh(index) && (chosen.is_some() || self.last[index].item.focused)
        });
        if !fresh {
            self.read_controls(&Limits::default())?;
        }
        Ok(())
    }

    /// The control that keys go to: the last one clicked or focused, or the
    /// one the app says has the focus.
    fn target_entry(&self) -> Option<&Entry> {
        let alive = |entry: &&Entry| unsafe { IsWindow(Some(entry.top)) }.as_bool();
        self.target
            .as_ref()
            .and_then(|target| self.last.iter().find(|entry| entry.item.runtime == *target))
            .filter(alive)
            .or_else(|| self.last.iter().find(|entry| entry.item.focused))
            .filter(alive)
    }

    /// The window that keys are posted to.
    fn key_window(&mut self) -> Result<HWND> {
        // A window that has become active since then gets the keys, such as a
        // dialog that a menu entry has opened. A click on a window that is not
        // the active one does not make it active, so its control stays the one.
        if let Some(front) = self.front_window()
            && let Some(entry) = self.target_entry()
            && entry.top != front
            && (self.front != Some(front) || Some(&entry.item.runtime) != self.target.as_ref())
        {
            return Ok(focus_of(front));
        }
        if let Some(entry) = self.target_entry() {
            if entry.item.hwnd != 0 && entry.hwnd != entry.top {
                return Ok(entry.hwnd);
            }
            // A row that was clicked: its list has the focus for a person,
            // also where the app could not take the focus out of sight.
            let focus = focus_of(entry.top);
            let row = matches!(entry.control.role.as_str(), "listitem" | "treeitem" | "row");
            let within = focus == entry.hwnd || unsafe { IsChild(entry.hwnd, focus) }.as_bool();
            if entry.hwnd != entry.top && !within && (row || focus == entry.top) {
                return Ok(entry.hwnd);
            }
            return Ok(focus);
        }
        // No control is known: where the app itself would send its keys.
        let found = self.found();
        let front = found
            .iter()
            .skip(1)
            .chain(found.first())
            .find(|window| thread_focus(window.thread).1 == Some(window.hwnd))
            .or(found.first());
        match front {
            Some(window) => Ok(focus_of(window.hwnd)),
            None => Err(self.no_window()),
        }
    }

    /// The control that has the focus by what Windows says of the app's
    /// own windows. The list may be from before the focus moved.
    fn focused_entry(&mut self) -> Result<Option<usize>> {
        let focus = self.key_window_of_app();
        let by_window = |inner: &Self| {
            let focus = focus?;
            inner
                .last
                .iter()
                .position(|entry| entry.item.hwnd == focus.0 as isize && entry.hwnd != entry.top)
        };
        if let Some(index) = by_window(self)
            && self.refresh(index)
        {
            return Ok(Some(index));
        }
        self.read_controls(&Limits::default())?;
        Ok(by_window(self).or_else(|| self.last.iter().position(|entry| entry.item.focused)))
    }

    /// The window for a key after one that may have moved the focus. `before` got
    /// that one. It stays the one if Windows names no control: some apps take
    /// no focus while they are out of sight.
    fn key_window_since(&mut self, before: HWND) -> Result<HWND> {
        let Some(focus) = self.key_window_of_app() else {
            return Err(self.no_window());
        };
        let within = focus != before && unsafe { IsChild(focus, before) }.as_bool();
        let shown = unsafe { IsWindowVisible(before) }.as_bool();
        Ok(if within && shown { before } else { focus })
    }

    /// The control that has the focus after a key may have moved it. The list
    /// is read again, since the one from before cannot tell.
    fn focus_since(&mut self) -> Result<Option<usize>> {
        self.read_controls(&Limits::default())?;
        let Some(focus) = self.key_window_of_app() else {
            return Err(self.no_window());
        };
        let has = |entry: &Entry| entry.item.focused && entry.hwnd == focus;
        // A field that is drawn in a window says more than that window.
        let drawn = |entry: &Entry| entry.item.hwnd == 0 && is_field(entry) && has(entry);
        let own = |entry: &Entry| entry.hwnd == focus && entry.item.hwnd != 0;
        // The text box in a combo box is not in the list by itself.
        let inner = |entry: &Entry| {
            entry.item.hwnd != 0
                && entry.hwnd != entry.top
                && is_field(entry)
                && unsafe { IsChild(entry.hwnd, focus) }.as_bool()
        };
        let find = |matches: &dyn Fn(&Entry) -> bool| self.last.iter().position(matches);
        Ok(find(&drawn)
            .or_else(|| find(&|entry| own(entry) && entry.hwnd != entry.top))
            .or_else(|| find(&inner))
            .or_else(|| find(&|entry| entry.item.focused)))
    }

    /// The control with the focus after `moved`, if that is known.
    fn focus_after(&mut self, moved: &Moved) -> Result<Option<usize>> {
        if let Some(index) = self.focus_since()? {
            return Ok(Some(index));
        }
        // Some windows have no focus while they are out of sight. A native
        // control that got the key has kept it if Windows still names no other.
        let unmoved = moved.focus == self.key_window_of_app();
        Ok(moved.from.as_ref().filter(|_| unmoved).and_then(|left| {
            self.last.iter().position(|entry| {
                entry.item.hwnd != 0
                    && entry.hwnd != entry.top
                    && entry.item.runtime == left.item.runtime
            })
        }))
    }

    /// The control that a key may take the focus from, and its text. After
    /// another such key only a Tab is worth reading the list for.
    fn field_with_focus(&mut self, tab: bool) -> Result<Option<Left>> {
        if let Some(moved) = &self.moved
            && !tab
        {
            let (from, focus) = (moved.from.clone(), moved.focus);
            return Ok(from.filter(|_| focus == self.key_window_of_app()));
        }
        let index = match (self.moved.clone(), &self.target) {
            (Some(moved), _) => self.focus_after(&moved)?,
            (None, Some(target)) => {
                let is_target = |entry: &Entry| entry.item.runtime == *target;
                self.last.iter().position(is_target)
            }
            (None, None) => self.focused_entry()?,
        };
        Ok(index.map(|index| {
            let entry = &self.last[index];
            Left {
                item: entry.item.clone(),
                value: self.value_of(entry),
            }
        }))
    }

    /// Its text now. `None` if it does not tell it.
    fn value_of(&self, entry: &Entry) -> Option<String> {
        let item = self.uia.refresh(&entry.element).ok();
        item.filter(|item| !item.password)
            .and_then(|item| item.value)
    }

    /// Where a text goes after a key that may have moved the focus. Fails if
    /// it would go to a field that was not meant.
    fn field_since(&mut self, moved: &Moved) -> Result<Option<usize>> {
        let key = &moved.key;
        let Some(index) = self.focus_after(moved)? else {
            if self.last.is_empty() {
                return Ok(None);
            }
            return Err(error(format!(
                "no control says that it has the focus after key:{key}, so nothing was typed. \
                 Use click: or focus: on the field first"
            )));
        };
        let entry = &self.last[index];
        // Any other key may well stay in the field.
        let tab = key.ends_with("Tab");
        let stayed = moved.from.as_ref();
        let stayed = stayed.filter(|left| tab && left.is(&entry.item));
        let others = self.last.iter().enumerate().any(|(other, field)| {
            other != index
                && field.top == entry.top
                && is_field(field)
                && field.item.enabled
                && !field.item.read_only
        });
        // An editor that has taken the Tab as text has another value now.
        if let Some(left) = stayed
            && others
            && match self.value_of(entry) {
                Some(now) => left.value.as_ref() == Some(&now),
                None => !takes_tabs(entry.hwnd),
            }
        {
            return Err(error(format!(
                "key:{key} did not move the focus out of {}, so nothing was typed. Use click: \
                 or focus: on the field you mean",
                entry.control.id
            )));
        }
        Ok(Some(index))
    }

    /// The topmost window of the app that is the active one of its thread and
    /// can take a key.
    fn front_window(&mut self) -> Option<HWND> {
        let found = self.found();
        let mut windows = found.iter().skip(1).chain(found.first());
        windows
            .find(|window| {
                thread_focus(window.thread).1 == Some(window.hwnd) && takes_input(window.hwnd)
            })
            .map(|window| window.hwnd)
    }

    /// Where the app itself would send its keys.
    fn key_window_of_app(&mut self) -> Option<HWND> {
        let found = self.found();
        found
            .iter()
            .skip(1)
            .chain(found.first())
            .find(|window| thread_focus(window.thread).1 == Some(window.hwnd))
            .or(found.first())
            .map(|window| focus_of(window.hwnd))
    }

    /// Replaces the text of a control.
    fn set_text(&mut self, wanted: &str, text: &str) -> Result<()> {
        let index = self.usable_entry(wanted)?;
        let entry = &self.last[index];
        let (top, id) = (entry.top, entry.control.id.clone());
        let element = entry.element.clone();
        if !entry.item.enabled {
            return Err(error(format!("{id} is disabled and takes no text")));
        }
        if entry.item.read_only && entry.item.value.is_some() {
            return Err(error(format!("{id} is read-only and takes no text")));
        }
        let value_now = |inner: &Self| -> Option<String> {
            inner.uia.refresh(&element).ok().and_then(|item| item.value)
        };
        let before = match entry.item.password {
            true => None,
            false => value_now(self),
        };
        self.target = Some(entry.item.runtime.clone());
        self.moved = None;
        if let Some(field) = text_window(entry) {
            // A native text box, as a person would: click, select all, type.
            let mut rect = Default::default();
            unsafe { GetWindowRect(field, &mut rect)? };
            let rect = [rect.left, rect.top, rect.right, rect.bottom];
            mouse(field, rect, true, true)?;
            wait_for(field);
            post(field, EM_SETSEL, 0, -1)?;
            post(field, WM_CLEAR, 0, 0)?;
            for unit in text.encode_utf16() {
                post(field, WM_CHAR, unit.into(), 1)?;
            }
            wait_for(field);
        } else {
            let value = unsafe {
                element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            };
            let Ok(value) = value else {
                let role = entry.control.role.as_str();
                let how = match role {
                    "combobox" => "Click it, then click the entry",
                    _ => "Try click: on it, key:Ctrl+A and type:",
                };
                return Err(error(format!(
                    "{id} is {} and does not let its text be replaced. {how}",
                    a(role)
                )));
            };
            // Many apps take over what was typed when the focus moves on.
            if !unsafe { element.CurrentHasKeyboardFocus() }.is_ok_and(|has| has.as_bool()) {
                let _ = unsafe { element.SetFocus() };
                wait_for(top);
            }
            if let Err(cause) = unsafe { value.SetValue(&BSTR::from(text)) }
                && cause.code().0 != TIMED_OUT
            {
                return Err(error(format!(
                    "{id} did not take the text: {}",
                    cause.message()
                )));
            }
            wait_for(top);
        }
        let Some(before) = before else {
            self.note_once(
                "typed unread",
                format!(
                    "{id} does not tell its text, so whether typing arrived there is not \
                     checked: look at the picture"
                ),
            );
            return Ok(());
        };
        let start = Instant::now();
        loop {
            let now = value_now(self);
            if now.as_deref() == Some(text) {
                return Ok(());
            }
            if start.elapsed() > Duration::from_millis(600) {
                let now = now.unwrap_or_default();
                if now == before {
                    return Err(error(format!(
                        "the text did not arrive in {id}: its value is still {before:?}"
                    )));
                }
                // An app may write a number its own way, or allow a few letters only.
                self.notes
                    .push(format!("{id} made {now:?} of the text it was given"));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        let chars = |hwnd: HWND| -> Result<()> {
            for unit in text.encode_utf16() {
                post(hwnd, WM_CHAR, unit.into(), 1)?;
            }
            wait_for(hwnd);
            Ok(())
        };
        let moved = self.moved.clone();
        if self.target.is_some() && moved.is_none() {
            self.refresh_target()?;
        }
        // The control that was clicked or focused last, if it takes text.
        // After a click on a button, the text goes where the focus is.
        // Not in a window that a dialog blocks by now: a person's keys go there.
        let alive = |entry: &Entry| takes_input(entry.top);
        let chosen = self.target.as_ref().and_then(|target| {
            self.last.iter().position(|entry| {
                entry.item.runtime == *target
                    && alive(entry)
                    && !NO_TEXT.contains(&entry.control.role.as_str())
                    && entry.item.enabled
            })
        });
        let index = match (moved, chosen) {
            (Some(moved), _) => self.field_since(&moved)?,
            (None, Some(index)) => Some(index),
            (None, None) => self.focused_entry()?,
        };
        let Some(index) = index else {
            // No control is known: the app is told as a keyboard would.
            let Some(hwnd) = self.key_window_of_app() else {
                return Err(self.no_window());
            };
            self.refuse_blocked("the control that has the keys", hwnd)?;
            chars(hwnd)?;
            self.note_once(
                "typed unseen",
                "The app does not say which control has the focus, so the text was sent to \
                 its window as keys. Whether it arrived is not checked: look at the picture",
            );
            return Ok(());
        };
        let entry = &self.last[index];
        let id = entry.control.id.clone();
        let role = entry.control.role.as_str();
        // What takes the focus and is called a text is where text is shown
        // and typed, as in a terminal.
        let label = NO_FOCUS.contains(&role) && !entry.item.focusable;
        if label || (NO_TEXT.contains(&role) && !NO_FOCUS.contains(&role)) {
            return Err(error(format!(
                "{id} has the focus, and {} takes no text. Use focus: on a field first",
                a(role)
            )));
        }
        if !entry.item.enabled {
            return Err(error(format!("{id} is disabled and takes no text")));
        }
        if entry.item.read_only && entry.item.value.is_some() {
            return Err(error(format!("{id} is read-only and takes no text")));
        }
        let top = entry.top;
        self.refuse_blocked(&id, top)?;
        let entry = &self.last[index];
        let element = entry.element.clone();
        let own = (entry.item.hwnd != 0 && entry.hwnd != entry.top).then_some(entry.hwnd);
        let secret = entry.item.password;
        // Whether the text arrived can be told from the value, if there is one.
        let value_now = |inner: &Self| -> Option<String> {
            inner.uia.refresh(&element).ok().and_then(|item| item.value)
        };
        let before = if secret { None } else { value_now(self) };
        let arrived = |inner: &Self, before: &str| {
            let start = Instant::now();
            loop {
                if value_now(inner).is_some_and(|now| now != before) {
                    return true;
                }
                if start.elapsed() > Duration::from_millis(400) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        match own {
            // A control with its own window takes characters whether or not
            // it has the focus.
            Some(hwnd) => chars(hwnd)?,
            // A control drawn by the app gets them only if the app agrees
            // that it has the focus.
            None => {
                if !unsafe { element.CurrentHasKeyboardFocus() }.is_ok_and(|has| has.as_bool()) {
                    let _ = unsafe { element.SetFocus() };
                    wait_for(top);
                }
                chars(focus_of(top))?;
            }
        }
        if text.is_empty() {
            return Ok(());
        }
        let Some(before) = before else {
            self.note_once(
                "typed unread",
                format!(
                    "{id} does not tell its text, so whether typing arrived there is not \
                     checked: look at the picture"
                ),
            );
            return Ok(());
        };
        if arrived(self, &before) {
            return Ok(());
        }
        if own.is_none() {
            // The characters did not arrive. Set the text as a whole.
            let value = unsafe {
                element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            };
            let whole = BSTR::from(format!("{before}{text}"));
            if let Ok(value) = value
                && unsafe { value.SetValue(&whole) }.is_ok()
            {
                wait_for(top);
                if arrived(self, &before) {
                    return Ok(());
                }
            }
        }
        Err(error(format!(
            "the text did not arrive in {id}: its value is still {before:?}"
        )))
    }
}

/// A key that may have moved the focus.
#[derive(Clone)]
pub(super) struct Moved {
    key: String,
    /// The window that got it.
    window: HWND,
    /// Where Windows said that keys go, before it.
    focus: Option<HWND>,
    /// The control that had the focus.
    from: Option<Left>,
}

#[derive(Clone)]
struct Left {
    item: Item,
    value: Option<String>,
}

impl Left {
    fn is(&self, item: &Item) -> bool {
        // Some elements have no ID of their own.
        self.item.runtime == item.runtime
            && self.item.kind == item.kind
            && self.item.name == item.name
            && self.item.rect == item.rect
    }
}

/// Whether the focus may be elsewhere after this key. Not after those that only
/// edit a text.
fn moves_focus(modifiers: &[VIRTUAL_KEY], key: VIRTUAL_KEY) -> bool {
    let edits = b"ACVXYZ".map(|letter| VIRTUAL_KEY(letter.into()));
    match modifiers {
        [VK_CONTROL] if edits.contains(&key) => false,
        [] | [VK_SHIFT] => {
            (VK_F1.0..=VK_F12.0).contains(&key.0)
                || [
                    VK_TAB, VK_RETURN, VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN,
                ]
                .contains(&key)
        }
        _ => true,
    }
}

/// WPF asks for held keys in a way that messages do not answer.
fn is_wpf(hwnd: HWND) -> bool {
    let top = unsafe { GetAncestor(hwnd, GA_ROOT) };
    desktop::class_of(top).starts_with("HwndWrapper[")
}

/// Where text is typed.
fn is_field(entry: &Entry) -> bool {
    ["edit", "document", "combobox", "spinner"].contains(&entry.control.role.as_str())
}

/// Whether a window keeps a Tab for itself.
fn takes_tabs(hwnd: HWND) -> bool {
    dialog_code(hwnd) & (DLGC_WANTTAB | DLGC_WANTALLKEYS) != 0
}

/// Which keys a window wants, as it tells a dialog.
fn dialog_code(hwnd: HWND) -> u32 {
    let mut code = 0;
    unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETDLGCODE,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut code),
        );
    }
    code as u32
}

/// Whether an element still is what it was: some lists use the same element
/// for another row once rows have come or gone.
fn is_still(then: &Item, now: &Item) -> bool {
    let has_size = |item: &Item| item.rect[2] > item.rect[0] && item.rect[3] > item.rect[1];
    then.kind == now.kind
        && then.name == now.name
        && then.automation_id == now.automation_id
        && (then.offscreen || !now.offscreen)
        && (has_size(now) || !has_size(then))
}

/// The native text box that a control is, or that is in it: a combo box and a
/// field with arrows have one.
fn text_window(entry: &Entry) -> Option<HWND> {
    let takes_text = |hwnd: &HWND| dialog_code(*hwnd) & DLGC_HASSETSEL != 0;
    if entry.item.hwnd == 0 || entry.hwnd == entry.top {
        return None;
    }
    if takes_text(&entry.hwnd) {
        return Some(entry.hwnd);
    }
    if !["combobox", "spinner"].contains(&entry.control.role.as_str()) {
        return None;
    }
    let next = |child: Option<HWND>| {
        unsafe { FindWindowExW(Some(entry.hwnd), child, None, None) }
            .ok()
            .filter(|child| !child.is_invalid())
    };
    std::iter::successors(next(None), |&child| next(Some(child))).find(takes_text)
}

/// Roles that take no focus when the app says so too.
const NO_FOCUS: [&str; 6] = ["text", "image", "group", "tooltip", "progress", "column"];
/// Roles that take no text.
const NO_TEXT: [&str; 12] = [
    "text", "image", "group", "tooltip", "progress", "column", "button", "checkbox", "radio",
    "link", "tab", "menuitem",
];

/// `a button`, `an image`.
fn a(role: &str) -> String {
    let article = if role.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    };
    format!("{article} {role}")
}

/// Whether a person could use it.
fn takes_input(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() && IsWindowEnabled(hwnd).as_bool() }
}

/// The window of `top`'s thread that has the focus, if it belongs to `top`.
fn focus_of(top: HWND) -> HWND {
    let (_, thread) = desktop::owner_of(top);
    let root = |hwnd: HWND| unsafe { GetAncestor(hwnd, GA_ROOT) };
    match thread_focus(thread).0 {
        Some(focus) if root(focus) == top => focus,
        _ => top,
    }
}

/// How a menu of Windows' own kind takes a click.
enum Native {
    /// An entry of the menu bar of `window`, counted from the left.
    Bar {
        window: HWND,
        /// The menu that must be open then.
        menu: HMENU,
        /// Tried in turn until it is.
        ways: Vec<Open>,
    },
    /// A command in a menu that is open or in the bar, which belongs to `window`.
    Command { window: HWND, id: u32 },
}

/// What opens an entry of a menu bar.
enum Open {
    /// Alt and the letter that is underlined in it.
    Letter(u16),
    /// Alt, then to the right this often, then Enter.
    Steps(usize),
}

impl Open {
    fn post(&self, window: HWND) -> Result<()> {
        let menu = SC_KEYMENU as usize;
        match *self {
            Open::Letter(letter) => post(window, WM_SYSCOMMAND, menu, letter as isize),
            Open::Steps(steps) => {
                post(window, WM_SYSCOMMAND, menu, 0)?;
                wait_for(window);
                let right = usize::from(VK_RIGHT.0);
                for _ in 0..steps {
                    post(window, WM_KEYDOWN, right, 1)?;
                }
                post(window, WM_KEYDOWN, usize::from(VK_RETURN.0), 1)
            }
        }
    }
}

/// The text of entry `position` of `menu`, as it was written: with `&`
/// before the underlined letter, and the shortcut after a tab.
fn menu_text(menu: HMENU, position: u32) -> String {
    let mut text = [0u16; 256];
    let length = unsafe { GetMenuStringW(menu, position, Some(&mut text), MF_BYPOSITION) };
    String::from_utf16_lossy(&text[..length.clamp(0, 255) as usize])
}

/// The name a menu entry is known by, from its text or from a control.
fn menu_name(text: &str) -> String {
    let text = text.split('\t').next().unwrap_or_default();
    text.replace('&', "").trim().to_lowercase()
}

/// The letter after the `&` of a menu text. `&&` is the sign itself.
fn menu_letter(text: &str) -> Option<u16> {
    let mut units = text.encode_utf16().peekable();
    while let Some(unit) = units.next() {
        if unit == u16::from(b'&') {
            match units.next() {
                Some(next) if next != u16::from(b'&') => return Some(next),
                _ => {}
            }
        }
    }
    None
}

/// What a click on `entry` needs if it is in a menu of Windows' own kind.
/// Fails if the entry is greyed.
fn native_menu(entry: &Entry, found: &[Found]) -> Result<Option<Native>> {
    let Some((native, state)) = find_in_menu(entry, found) else {
        return Ok(None);
    };
    // The app would get the command of a greyed entry all the same.
    if state & (MF_GRAYED | MF_DISABLED).0 != 0 {
        return Err(error(format!("{} is disabled", entry.control.id)));
    }
    Ok(Some(native))
}

/// The menu that the window of a menu shows.
fn shown_menu(window: HWND) -> HMENU {
    let mut shown = 0;
    unsafe {
        SendMessageTimeoutW(
            window,
            MN_GETHMENU,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut shown),
        );
    }
    HMENU(shown as *mut _)
}

/// And the `MF_*` flags of the entry.
fn find_in_menu(entry: &Entry, found: &[Found]) -> Option<(Native, u32)> {
    if entry.item.kind != controls::MENU_ITEM {
        return None;
    }
    let wanted = menu_name(&entry.item.name);
    if wanted.is_empty() {
        return None;
    }
    let count = |menu: HMENU| unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32;
    let position = |menu: HMENU| {
        (0..count(menu)).find(|&position| menu_name(&menu_text(menu, position)) == wanted)
    };
    // An entry with a menu has the number of its entries in the high byte.
    let state = |menu: HMENU, at: u32| match unsafe { GetMenuState(menu, at, MF_BYPOSITION) } {
        u32::MAX => 0,
        state => state & 0xff,
    };
    if desktop::class_of(entry.top) != MENU {
        // An entry of the menu bar.
        let bar = unsafe { GetMenu(entry.top) };
        if bar.is_invalid() {
            return None;
        }
        let at = position(bar)?;
        let state = state(bar, at);
        let menu = unsafe { GetSubMenu(bar, at as i32) };
        if menu.is_invalid() {
            // A command that stands in the bar itself.
            let id = unsafe { GetMenuItemID(bar, at as i32) };
            let window = entry.top;
            return Some((Native::Command { window, id }, state));
        }
        // Another entry with the same letter would open, or none.
        let letter_of = |at: u32| {
            let letter = menu_letter(&menu_text(bar, at))?;
            char::from_u32(letter.into()).map(|letter| letter.to_ascii_lowercase())
        };
        let letter = menu_letter(&menu_text(bar, at));
        let alone = (0..count(bar)).filter(|&other| letter_of(other) == letter_of(at));
        let letter = letter.filter(|_| alone.count() == 1);
        let steps = Open::Steps(at as usize);
        let ways = letter.map(Open::Letter).into_iter().chain([steps]);
        let bar = Native::Bar {
            window: entry.top,
            menu,
            ways: ways.collect(),
        };
        return Some((bar, state));
    }
    // An entry of an open menu. A menu that hangs from a menu bar sends its
    // command to the window of that bar. Any other menu is left to the app.
    let shown = shown_menu(entry.top);
    if shown.is_invalid() {
        return None;
    }
    let at = position(shown)?;
    if !unsafe { GetSubMenu(shown, at as i32) }.is_invalid() {
        return None;
    }
    let id = unsafe { GetMenuItemID(shown, at as i32) };
    let window = found.iter().find(|window| {
        let bar = unsafe { GetMenu(window.hwnd) };
        !bar.is_invalid()
            && (0..count(bar)).any(|position| unsafe { GetSubMenu(bar, position as i32) } == shown)
    })?;
    let window = window.hwnd;
    Some((Native::Command { window, id }, state(shown, at)))
}

/// What an app shows around a click.
#[derive(Clone, PartialEq)]
struct Trace {
    item: Option<Item>,
    windows: Vec<(isize, [i32; 4], String)>,
    /// The pictures of the main window and of the menu, tile by tile.
    tiles: Vec<Vec<u64>>,
    /// The pictures show what the app draws.
    whole: bool,
}

/// Whether the app did anything in between. `None` if that cannot be told.
fn reaction(before: Option<&Trace>, after: Option<&Trace>) -> Option<bool> {
    let (before, after) = (before?, after?);
    if before != after {
        return Some(true);
    }
    (before.whole && before.item.is_some()).then_some(false)
}

/// An entry of a menu that the app draws itself. It takes the messages of a
/// mouse, as it does from a person, and that saves the two seconds. A
/// command behind it may open a dialog, and the app then answers at once,
/// which it does not when UI Automation waits in it for the command to end.
fn drawn_menu_entry(entry: &Entry) -> bool {
    entry.item.hwnd == 0 && entry.item.kind == controls::MENU_ITEM
}

/// Opens a closed menu or list. It does nothing to one that is open.
fn expand(entry: &Entry) -> bool {
    let pattern = unsafe {
        entry
            .element
            .GetCachedPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
    };
    pattern.is_ok_and(|pattern| match unsafe { pattern.Expand() } {
        Ok(()) => true,
        Err(cause) => cause.code().0 == TIMED_OUT,
    })
}

/// Clicks, and says whether the control was closed and was asked to open.
/// `by_mouse` sends an entry of a drawn menu the messages of a mouse.
fn click(entry: &Entry, by_mouse: bool) -> Result<bool> {
    if !entry.item.enabled {
        return Err(error(format!("{} is disabled", entry.control.id)));
    }
    // A native control takes a click as a message, as it does from a mouse.
    // That is quick, and nothing has to come to the front for it.
    if entry.hwnd != entry.top {
        let class = desktop::class_of(entry.hwnd).to_ascii_lowercase();
        if entry.item.hwnd != 0 && class.contains("button") {
            return post(entry.hwnd, BM_CLICK, 0, 0).map(|()| false);
        }
        let rows = [
            "listbox",
            "syslistview32",
            "systreeview32",
            "systabcontrol32",
        ];
        if rows.iter().any(|known| class.contains(known)) {
            return mouse(entry.hwnd, clicked_part(entry), true, true).map(|()| false);
        }
    }
    if by_mouse {
        return mouse(entry.hwnd, entry.item.rect, true, true)
            .map(|()| entry.item.expanded == Some(0));
    }
    let element = &entry.element;
    let collapsed = entry.item.expanded == Some(0);
    // A call that times out has reached the app: it is busy with the click,
    // for example in a dialog that the click opened.
    let done = |result: windows::core::Result<()>| match result {
        Ok(()) => true,
        Err(cause) => cause.code().0 == TIMED_OUT,
    };
    // What acted: nothing, a pattern, or the pattern that opens.
    let acted = (|| unsafe {
        if let Ok(invoke) =
            element.GetCachedPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            && done(invoke.Invoke())
        {
            return Some(false);
        }
        if let Ok(toggle) =
            element.GetCachedPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
            && done(toggle.Toggle())
        {
            return Some(false);
        }
        if let Ok(item) = element
            .GetCachedPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            && done(item.Select())
        {
            return Some(false);
        }
        if let Ok(expand) = element
            .GetCachedPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
        {
            let result = if collapsed {
                expand.Expand()
            } else {
                expand.Collapse()
            };
            if done(result) {
                return Some(collapsed);
            }
        }
        if let Ok(legacy) = element.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
            UIA_LegacyIAccessiblePatternId,
        ) && done(legacy.DoDefaultAction())
        {
            return Some(false);
        }
        None
    })();
    if let Some(expanded) = acted {
        return Ok(expanded);
    }
    // What is left is what a mouse would cause, as messages.
    mouse(entry.hwnd, entry.item.rect, true, true).map(|()| false)
}

const MODIFIERS: [(&str, VIRTUAL_KEY); 3] =
    [("Ctrl", VK_CONTROL), ("Shift", VK_SHIFT), ("Alt", VK_MENU)];

/// `Ctrl+Shift+S` as its modifiers and its key.
fn combination(name: &str) -> Result<(Vec<VIRTUAL_KEY>, VIRTUAL_KEY)> {
    let mut parts: Vec<&str> = name.split('+').collect();
    // `Ctrl++` is Ctrl and the plus key.
    if name.ends_with("++") || name == "+" {
        parts.truncate(parts.len() - 2);
        parts.push("+");
    }
    let last = parts.pop().unwrap_or_default();
    let mut modifiers = Vec::new();
    for part in parts {
        let modifier = MODIFIERS
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(part))
            .ok_or_else(|| error(format!("unknown modifier {part:?}. Use Ctrl, Shift or Alt")))?;
        modifiers.push(modifier.1);
    }
    Ok((modifiers, key(last)?))
}

fn key(name: &str) -> Result<VIRTUAL_KEY> {
    const CODES: [VIRTUAL_KEY; winstage::KEYS.len()] = [
        VK_RETURN, VK_ESCAPE, VK_TAB, VK_SPACE, VK_BACK, VK_DELETE, VK_INSERT, VK_HOME, VK_END,
        VK_PRIOR, VK_NEXT, VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN,
    ];
    if let Some(index) = winstage::KEYS.iter().position(|known| *known == name) {
        return Ok(CODES[index]);
    }
    if let [letter @ (b'A'..=b'Z' | b'0'..=b'9')] = name.as_bytes() {
        return Ok(VIRTUAL_KEY((*letter).into()));
    }
    if let [letter @ b'a'..=b'z'] = name.as_bytes() {
        return Ok(VIRTUAL_KEY(letter.to_ascii_uppercase().into()));
    }
    let number = name
        .strip_prefix('F')
        .and_then(|number| number.parse::<u16>().ok())
        .filter(|number| (1..=12).contains(number));
    if let Some(number) = number {
        return Ok(VIRTUAL_KEY(VK_F1.0 + number - 1));
    }
    let sign = match name {
        "+" => VK_OEM_PLUS,
        "-" => VK_OEM_MINUS,
        "," => VK_OEM_COMMA,
        "." => VK_OEM_PERIOD,
        _ => {
            return Err(error(format!(
                "unknown key {name:?}. Use A to Z, 0 to 9, F1 to F12, {}, with Ctrl+, Shift+ \
                 or Alt+ before it",
                winstage::KEYS.join(", ")
            )));
        }
    };
    Ok(sign)
}

/// A key as the messages a keyboard would cause. With modifiers, the app's
/// thread is told for that moment that they are down, since it asks Windows
/// and not the message. That is the state of its own queue, not the keyboard.
fn press(hwnd: HWND, modifiers: &[VIRTUAL_KEY], key: VIRTUAL_KEY) -> Result<()> {
    let scan = unsafe { MapVirtualKeyW(key.0.into(), MAPVK_VK_TO_VSC) } as isize;
    let alt = modifiers.contains(&VK_MENU);
    let (down, up) = if alt {
        (WM_SYSKEYDOWN, WM_SYSKEYUP)
    } else {
        (WM_KEYDOWN, WM_KEYUP)
    };
    let context = if alt { 1 << 29 } else { 0 };
    let send = || -> Result<()> {
        post(hwnd, down, key.0.into(), 1 | scan << 16 | context)?;
        post(hwnd, up, key.0.into(), 1 | scan << 16 | context | 3 << 30)
    };
    if modifiers.is_empty() {
        return send();
    }
    let (_, thread) = desktop::owner_of(hwnd);
    let own = unsafe { GetCurrentThreadId() };
    if !unsafe { AttachThreadInput(own, thread, true) }.as_bool() {
        return Err(error("the app does not take key combinations from outside"));
    }
    let mut before = [0u8; 256];
    let result = unsafe {
        let _ = GetKeyboardState(&mut before);
        let mut held = before;
        for modifier in modifiers {
            held[modifier.0 as usize] = 0x80;
        }
        let _ = SetKeyboardState(&held);
        let result = send();
        // The app reads the state when it takes the message.
        wait_for(hwnd);
        std::thread::sleep(Duration::from_millis(30));
        let _ = SetKeyboardState(&before);
        result
    };
    let _ = unsafe { AttachThreadInput(own, thread, false) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_texts() {
        assert_eq!(menu_name("&Word Wrap"), "word wrap");
        assert_eq!(menu_name("&New\tCtrl+N"), "new");
        assert_eq!(menu_name("Save && Close"), "save  close");
        assert_eq!(menu_letter("F&ormat"), Some(u16::from(b'o')));
        assert_eq!(menu_letter("Save && &Close"), Some(u16::from(b'C')));
        assert_eq!(menu_letter("Plain"), None);
    }

    #[test]
    fn keys_that_may_move_the_focus() {
        let moves = |name: &str| {
            let (modifiers, key) = combination(name).unwrap();
            moves_focus(&modifiers, key)
        };
        for name in [
            "Tab",
            "Shift+Tab",
            "Enter",
            "Escape",
            "Up",
            "F6",
            "Ctrl+F",
            "Alt+N",
            "Ctrl+Tab",
        ] {
            assert!(moves(name), "{name}");
        }
        for name in [
            "A",
            "Shift+A",
            "Backspace",
            "Home",
            "Ctrl+A",
            "Ctrl+V",
            "Space",
        ] {
            assert!(!moves(name), "{name}");
        }
    }

    #[test]
    fn a_click_is_repeated_only_if_the_app_did_nothing() {
        let trace = Trace {
            item: Some(Item::default()),
            windows: vec![(1, [0; 4], "Notes".into())],
            tiles: vec![vec![1, 2], vec![3]],
            whole: true,
        };
        let ask = |before: &Trace, after: &Trace| reaction(Some(before), Some(after));
        assert_eq!(ask(&trace, &trace), Some(false));
        let mut drawn = trace.clone();
        drawn.tiles[1][0] = 4;
        let mut titled = trace.clone();
        titled.windows[0].2 = "Notes *".into();
        let mut checked = trace.clone();
        checked.item.as_mut().unwrap().checked = Some(1);
        for changed in [&drawn, &titled, &checked] {
            assert_eq!(ask(&trace, changed), Some(true));
        }
        // The app may have done something that no picture shows.
        let blind = Trace {
            whole: false,
            ..trace.clone()
        };
        assert_eq!(ask(&blind, &blind), None);
        assert_eq!(reaction(None, Some(&trace)), None);
        assert_eq!(reaction(Some(&trace), None), None);
    }

    #[test]
    fn an_element_that_shows_another_row_is_not_the_same() {
        let item = |name: &str| Item {
            name: name.into(),
            rect: [0, 0, 10, 10],
            ..Default::default()
        };
        let moved = Item {
            rect: [0, 10, 10, 20],
            enabled: true,
            ..item("Bob")
        };
        assert!(is_still(&item("Bob"), &moved));
        assert!(!is_still(&item("Bob"), &item("Carol")));
        let gone = Item {
            rect: [0; 4],
            ..item("Bob")
        };
        assert!(!is_still(&item("Bob"), &gone));
    }

    #[test]
    fn key_names_and_combinations() {
        assert_eq!(combination("Enter").unwrap(), (vec![], VK_RETURN));
        assert_eq!(
            combination("Ctrl+S").unwrap(),
            (vec![VK_CONTROL], VIRTUAL_KEY(0x53))
        );
        assert_eq!(
            combination("ctrl+Shift+F5").unwrap(),
            (vec![VK_CONTROL, VK_SHIFT], VK_F5)
        );
        assert_eq!(
            combination("Ctrl++").unwrap(),
            (vec![VK_CONTROL], VK_OEM_PLUS)
        );
        assert_eq!(combination("Alt+Left").unwrap(), (vec![VK_MENU], VK_LEFT));
        for unknown in ["", "Win+R", "Ctrl+", "Hyper", "F13"] {
            assert!(combination(unknown).is_err(), "{unknown}");
        }
    }
}
