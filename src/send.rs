//! Sending a step to a window as the messages real input would cause.

use std::{cell::RefCell, ffi::c_void};

use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    Graphics::Gdi::ClientToScreen,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

use crate::{Action, Control, Result, invalid};

/// Do what an [`Action`] says with window messages. For a driver whose
/// controls are drawn by the window `hwnd` itself; call it on its thread.
///
/// - `click`, `double-click`, `mouse-down` and `hover` go to the middle of the control in `controls`.
/// - `set` replaces the text of the control. A native text box takes it at once.
///   One that the app draws gets a click, End, a Backspace for each letter of
///   `value` in its state, and the new text. Handle [`Action::Set`] in the
///   driver if that does not fit, such as for a text of several lines.
/// - `type` and `key` go where a real keyboard would send them: to the window,
///   or to the native text box or the dialog of it that has the focus.
///   [`KEYS`] lists the key names.
/// - `scroll` turns the wheel at the middle of the window. 120 is one notch,
///   and a positive DY scrolls up.
/// - `resize` sets the outer size of the window.
/// - `theme` is an error, too: handle [`Action::Theme`] if the app has two looks.
/// - `focus` is an error: how a control gets the focus without a click is up
///   to the app, so handle [`Action::Focus`] in the driver.
///
/// Messages are posted, as real input is. So this returns before the app has
/// handled them, and a click may open a menu or a dialog that stays open.
///
/// The app sees messages, not input. `GetCursorPos` and `GetKeyState` still
/// report the real mouse and keyboard, so there are no key combinations.
pub fn send(hwnd: *mut c_void, action: &Action, controls: &[Control]) -> Result<()> {
    let hwnd = HWND(hwnd);
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return Err(invalid("send needs the HWND of an open window"));
    }
    match action {
        Action::Click(id) | Action::DoubleClick(id) | Action::MouseDown(id) | Action::Hover(id) => {
            let bounds = controls
                .iter()
                .find(|control| control.id == *id)
                .ok_or_else(|| invalid(format!("unknown control {id:?}")))?
                .bounds;
            let point = point(
                bounds.x + (bounds.width / 2) as i32,
                bounds.y + (bounds.height / 2) as i32,
            );
            post(hwnd, WM_MOUSEMOVE, 0, point)?;
            if !matches!(action, Action::Hover(_)) {
                post(hwnd, WM_LBUTTONDOWN, 1, point)?;
            }
            if matches!(action, Action::Click(_) | Action::DoubleClick(_)) {
                post(hwnd, WM_LBUTTONUP, 0, point)?;
            }
            if matches!(action, Action::DoubleClick(_)) {
                // Windows sends this one only to a class that asks for it.
                let style = unsafe { GetClassLongW(hwnd, GCL_STYLE) };
                let second = match style & CS_DBLCLKS.0 {
                    0 => WM_LBUTTONDOWN,
                    _ => WM_LBUTTONDBLCLK,
                };
                post(hwnd, second, 1, point)?;
                post(hwnd, WM_LBUTTONUP, 0, point)?;
            }
        }
        Action::Focus(_) => {
            return Err(invalid(
                "send cannot move the focus. Handle Action::Focus in the driver, or use click",
            ));
        }
        Action::Theme { .. } => {
            return Err(invalid(
                "the app does not say how to change its theme. Handle Action::Theme in the driver",
            ));
        }
        Action::Type(text) => {
            for unit in text.encode_utf16() {
                post(focused(hwnd), WM_CHAR, unit.into(), 1)?;
            }
        }
        Action::Set { id, text } => set(hwnd, id, text, controls)?,
        Action::Key(name) => {
            let key = key(name)?;
            press(focused(hwnd), key)?;
        }
        Action::Scroll { dx, dy } => {
            let mut client = RECT::default();
            unsafe { GetClientRect(hwnd, &mut client)? };
            let mut at = POINT {
                x: client.right / 2,
                y: client.bottom / 2,
            };
            let _ = unsafe { ClientToScreen(hwnd, &mut at) };
            for (delta, wheel) in [(*dx, WM_MOUSEHWHEEL), (*dy, WM_MOUSEWHEEL)] {
                if delta != 0 {
                    let delta = delta.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
                    let keys_and_delta = usize::from(delta as u16) << 16;
                    post(hwnd, wheel, keys_and_delta, point(at.x, at.y))?;
                }
            }
        }
        Action::Resize { width, height } => unsafe {
            let flags = SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER;
            SetWindowPos(hwnd, None, 0, 0, *width as i32, *height as i32, flags)?;
        },
    }
    Ok(())
}

fn post(to: HWND, message: u32, w: usize, l: isize) -> Result<()> {
    unsafe { PostMessageW(Some(to), message, WPARAM(w), LPARAM(l))? };
    Ok(())
}

/// The app's message loop sees a key before the window does, and
/// TranslateMessage adds the character.
fn press(hwnd: HWND, key: u16) -> Result<()> {
    let scan = unsafe { MapVirtualKeyW(key.into(), MAPVK_VK_TO_VSC) } as isize;
    post(hwnd, WM_KEYDOWN, key.into(), 1 | scan << 16)?;
    post(hwnd, WM_KEYUP, key.into(), 1 | scan << 16 | 3 << 30)
}

fn set(hwnd: HWND, id: &str, text: &str, controls: &[Control]) -> Result<()> {
    const EM_SETSEL: u32 = 0xB1;
    const EM_REPLACESEL: u32 = 0xC2;
    const ES_READONLY: i32 = 0x800;
    let control = controls
        .iter()
        .find(|control| control.id == *id)
        .ok_or_else(|| invalid(format!("unknown control {id:?}")))?;
    let middle = POINT {
        x: control.bounds.x + (control.bounds.width / 2) as i32,
        y: control.bounds.y + (control.bounds.height / 2) as i32,
    };
    let child = unsafe { ChildWindowFromPointEx(hwnd, middle, CWP_SKIPINVISIBLE) };
    if !child.is_invalid() && child != hwnd {
        let code = unsafe { SendMessageW(child, WM_GETDLGCODE, None, None) }.0 as u32;
        if code & DLGC_HASSETSEL == 0 {
            return Err(invalid(format!("{id} is a window that takes no text")));
        }
        if unsafe { GetWindowLongW(child, GWL_STYLE) } & ES_READONLY != 0 {
            return Err(invalid(format!("{id} is read-only")));
        }
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe {
            SendMessageW(child, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            let text = LPARAM(text.as_ptr() as isize);
            SendMessageW(child, EM_REPLACESEL, Some(WPARAM(1)), Some(text));
        }
        return Ok(());
    }
    let value = control.state["value"].as_str().ok_or_else(|| {
        invalid(format!(
            "{id} does not say what text is in it, so set cannot remove that. Give its state a \"value\", or handle Action::Set in the driver"
        ))
    })?;
    let at = point(middle.x, middle.y);
    post(hwnd, WM_MOUSEMOVE, 0, at)?;
    post(hwnd, WM_LBUTTONDOWN, 1, at)?;
    post(hwnd, WM_LBUTTONUP, 0, at)?;
    press(hwnd, VK_END.0)?;
    for _ in value.chars() {
        press(hwnd, VK_BACK.0)?;
    }
    // TranslateMessage puts the character of each Backspace behind all that is
    // posted now. So the text waits until the queue is empty, as a timer does.
    if !text.is_empty() {
        LATER.with_borrow_mut(|later| later.push((hwnd, text.into())));
        if unsafe { SetTimer(None, 0, 0, Some(type_later)) } == 0 {
            LATER.take();
            return Err(windows::core::Error::from_thread().into());
        }
    }
    Ok(())
}

thread_local! {
    /// Text to type, and the window it is for.
    static LATER: RefCell<Vec<(HWND, String)>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn type_later(_: HWND, _: u32, timer: usize, _: u32) {
    let _ = unsafe { KillTimer(None, timer) };
    for (hwnd, text) in LATER.take() {
        for unit in text.encode_utf16() {
            // Fails if the window has closed.
            let _ = post(hwnd, WM_CHAR, unit.into(), 1);
        }
    }
}

fn point(x: i32, y: i32) -> isize {
    (i32::from(y as i16) << 16 | i32::from(x as u16)) as isize
}

/// The window of ours that has the focus, if it belongs to `hwnd`.
fn focused(hwnd: HWND) -> HWND {
    let owner = |window| unsafe { GetAncestor(window, GA_ROOTOWNER) };
    let focus = unsafe { GetFocus() };
    if !focus.is_invalid() && owner(focus) == owner(hwnd) {
        focus
    } else {
        hwnd
    }
}

/// The names `key:NAME` accepts with [`send`], besides A to Z, 0 to 9 and F1 to F12.
pub const KEYS: [&str; 15] = [
    "Enter",
    "Escape",
    "Tab",
    "Space",
    "Backspace",
    "Delete",
    "Insert",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Left",
    "Right",
    "Up",
    "Down",
];

fn key(name: &str) -> Result<u16> {
    const CODES: [VIRTUAL_KEY; KEYS.len()] = [
        VK_RETURN, VK_ESCAPE, VK_TAB, VK_SPACE, VK_BACK, VK_DELETE, VK_INSERT, VK_HOME, VK_END,
        VK_PRIOR, VK_NEXT, VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN,
    ];
    if let Some(index) = KEYS.iter().position(|known| *known == name) {
        return Ok(CODES[index].0);
    }
    if let [letter @ (b'A'..=b'Z' | b'0'..=b'9')] = name.as_bytes() {
        return Ok((*letter).into());
    }
    let number = name
        .strip_prefix('F')
        .and_then(|number| number.parse::<u16>().ok())
        .filter(|number| (1..=12).contains(number));
    match number {
        Some(number) => Ok(VK_F1.0 + number - 1),
        None => Err(invalid(format!(
            "unknown key {name:?}. Use A to Z, 0 to 9, F1 to F12, {}",
            KEYS.join(", ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names() {
        assert_eq!(key("Enter").unwrap(), 13);
        assert_eq!(key("PageDown").unwrap(), 0x22);
        assert_eq!(key("Q").unwrap(), 0x51);
        assert_eq!(key("F12").unwrap(), 0x7b);
        for unknown in ["", "q", "F0", "F13", "F1x", "Ctrl+A", "enter"] {
            let error = key(unknown).unwrap_err().to_string();
            assert!(error.contains("PageDown"), "{error}");
        }
    }

    #[test]
    fn points_keep_their_sign() {
        assert_eq!(point(5, 7), 7 << 16 | 5);
        assert_eq!(point(-1, -2) as i32, -2 << 16 | 0xffff);
    }
}
