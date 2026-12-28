//! The seam between a session and an open app.
//!
//! A session talks to the app only through [`Way`]. There are two: from
//! outside, for any app (`crate::outside::Outside`), and from inside, for an
//! app that embeds the library.
//!
//! A way may be used from any one thread. Whatever must happen on the
//! app's desktop, the way does on a thread of its own.

use std::time::Duration;

use winstage::{Action, Control, Frame, Rect, Result};

pub trait Way {
    /// The app's top-level windows that can be seen, the main one first. Also
    /// its dialogs, popups and open menus, and the windows of processes it started.
    fn windows(&mut self) -> Result<Vec<Window>>;

    /// What an agent can read or use, in reading order, without layout wrappers.
    ///
    /// - `id` is short and stays the same while the control lives.
    /// - `bounds` are in the pixels of the picture of the control's window.
    /// - `state` has only what applies and differs from the usual:
    ///   `value` (text), `checked` (true, false or "mixed"), `selected`,
    ///   `expanded`, `focused`, `password`, `readonly`, `offscreen` (true only),
    ///   `enabled` (false only), `window` (the handle, for a control outside
    ///   the main window), and `automation_id` (when it is not the `id`).
    ///
    /// A tree too large or too slow to read in time is cut short, and
    /// [`Way::notes`] says so.
    fn controls(&mut self) -> Result<Vec<Control>>;

    /// Whether the last list was cut short.
    fn is_cut(&self) -> bool {
        false
    }

    /// Returns once the app has handled it, or after a limit. A control is
    /// named by its `id`, by its automation ID, or by its name when only one
    /// control has that name.
    fn perform(&mut self, action: &Action) -> Result<()>;

    /// A picture of one window, by handle, or of the main window.
    fn picture(&mut self, window: Option<isize>) -> Result<Shot>;

    /// Wait until the app is ready: nothing changes any more. `false` when it
    /// still changed at the limit. Something that never stops, such as a
    /// spinner or a text cursor, does not count once it is known to repeat.
    fn settle(&mut self, limit: Duration) -> Result<bool>;

    /// What the caller should pass on, once: controls left out, a picture
    /// that cannot be taken and what to do about it. Empties the list.
    fn notes(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// The exit code, once the app's first process has ended.
    fn exited(&mut self) -> Option<u32>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// The HWND, or any number that stays the same while the window lives.
    pub handle: isize,
    pub title: String,
    /// The name of its window class.
    pub class: String,
    /// Physical pixels on the app's desktop.
    pub bounds: Rect,
    /// The one that gets the keys.
    pub foreground: bool,
    /// False while the app lets nobody use it: a dialog is open, mostly.
    pub enabled: bool,
    /// How many windows of the app are in front of it.
    pub behind: usize,
    /// The window it belongs to, for a dialog, a popup or a menu.
    pub owner: Option<isize>,
}

impl Window {
    fn is_menu(&self) -> bool {
        self.class == "#32768"
    }

    /// Its title, or what it is.
    pub fn label(&self) -> String {
        match self.title.trim() {
            _ if self.is_menu() => "a menu".into(),
            "" => format!(
                "a {}x{} window without a title",
                self.bounds.width, self.bounds.height
            ),
            title => title.into(),
        }
    }

    /// What to call it in a sentence.
    pub fn name(&self) -> String {
        match self.label() {
            title if title == self.title.trim() => format!("\"{title}\""),
            other => other,
        }
    }
}

/// Whether a person can use nothing in this window now, and the dialog that is
/// open instead, if it is known. Goes by what Windows says: a window that a
/// dialog blocks is disabled.
pub fn blocked(windows: &[Window], handle: isize) -> Option<Option<&Window>> {
    let of = |handle: isize| windows.iter().find(|window| window.handle == handle);
    let window = of(handle).filter(|window| !window.enabled)?;
    let mut usable: Vec<_> = windows
        .iter()
        .filter(|other| {
            other.enabled && !other.is_menu() && !other.class.contains("tooltips_class32")
        })
        .collect();
    usable.sort_by_key(|other| (!other.foreground, other.behind));
    let belongs = |other: &&&Window| {
        let up = |window: &&Window| window.owner.and_then(of);
        // No longer than the list: owners could go round in a circle.
        std::iter::successors(up(other), up)
            .take(windows.len())
            .any(|owner| owner.handle == handle)
    };
    // Some dialogs have no owner, and block all windows of their thread.
    let front = |other: &&&Window| other.behind < window.behind;
    let by = usable.iter().find(belongs);
    Some(by.or_else(|| usable.iter().find(front)).copied())
}

/// Why nothing can be done with `what`, if it is in a window that is blocked.
pub fn refusal(what: &str, windows: &[Window], handle: isize) -> Option<String> {
    let by = blocked(windows, handle)?;
    let window = windows.iter().find(|window| window.handle == handle)?;
    let window = window.name();
    Some(match by.map(Window::name) {
        Some(by) => format!(
            "{what} cannot be used now: it is in the window {window}, which is blocked while {by} is open. Use or close {by} first"
        ),
        None => format!(
            "{what} cannot be used now: it is in the window {window}, which the app has disabled"
        ),
    })
}

#[derive(Debug)]
pub struct Shot {
    pub frame: Frame,
    pub trust: Trust,
}

/// Whether a picture shows what a person would see.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Nothing speaks against it.
    Good,
    /// One colour, or nothing was drawn into it. Not what the app shows.
    Blank,
    /// The same as the picture before, although the app's controls changed.
    Stale,
    /// A part is missing. Says which, and why if that is known.
    Partial(String),
}

impl Trust {
    pub fn is_good(&self) -> bool {
        *self == Self::Good
    }

    /// One word for JSON: `good`, `blank`, `stale` or `partial`.
    pub fn word(&self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Blank => "blank",
            Self::Stale => "stale",
            Self::Partial(_) => "partial",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(handle: isize, title: &str, enabled: bool, owner: Option<isize>) -> Window {
        Window {
            handle,
            title: title.into(),
            class: "app".into(),
            bounds: Rect::new(0, 0, 30, 20),
            foreground: false,
            enabled,
            behind: 9 - handle as usize,
            owner,
        }
    }

    #[test]
    fn the_dialog_that_blocks_a_window_is_named() {
        let mut windows = vec![
            window(1, "Notes", false, None),
            window(2, "Options", false, Some(1)),
            window(3, "Colour", true, Some(2)),
        ];
        let by = |windows: &[Window], handle| {
            blocked(windows, handle).map(|by| by.map(|by| by.title.clone()))
        };
        assert_eq!(by(&windows, 1), Some(Some("Colour".into())));
        assert_eq!(by(&windows, 2), Some(Some("Colour".into())));
        assert_eq!(by(&windows, 3), None);
        assert_eq!(
            refusal("save", &windows, 1).unwrap(),
            "save cannot be used now: it is in the window \"Notes\", which is blocked while \"Colour\" is open. Use or close \"Colour\" first"
        );
        // Its owner is not told: what is in front of the window is the one.
        windows[2].owner = Some(77);
        assert_eq!(by(&windows, 1), Some(Some("Colour".into())));
        windows[2].behind = 9;
        windows[0].behind = 0;
        assert_eq!(by(&windows, 1), Some(None));
        // A menu or a tooltip blocks nothing.
        windows[0].behind = 9;
        windows[2].behind = 0;
        for class in ["#32768", "tooltips_class32"] {
            windows[2].class = class.into();
            assert_eq!(by(&windows, 1), Some(None), "{class}");
        }
        assert!(
            refusal("save", &windows, 1)
                .unwrap()
                .contains("the app has disabled")
        );
    }

    #[test]
    fn a_window_that_is_open_beside_another_blocks_nothing() {
        let windows = [
            window(1, "Notes", true, None),
            window(2, "Find", true, Some(1)),
        ];
        assert_eq!(blocked(&windows, 1), None);
        assert_eq!(refusal("save", &windows, 1), None);
        assert_eq!(blocked(&windows, 7), None);
    }

    #[test]
    fn a_window_has_a_name_for_a_sentence() {
        let mut one = window(1, "Notes", true, None);
        assert_eq!(one.name(), "\"Notes\"");
        one.title.clear();
        assert_eq!(one.name(), "a 30x20 window without a title");
        one.class = "#32768".into();
        assert_eq!(one.name(), "a menu");
    }
}
