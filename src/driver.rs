use std::{
    fmt::{self, Display, Formatter},
    path::PathBuf,
    str::FromStr,
    time::Duration,
};

use serde_json::{Value, json};

use crate::{Rect, Result, invalid};

/// Something in the app that can be seen or pressed.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Control {
    pub id: String,
    pub role: String,
    pub name: String,
    /// Physical pixels, counted from the top left of the window's client area.
    pub bounds: Rect,
    pub state: Value,
}

impl Control {
    /// Keep the ID the same between runs. The role and the name are for people
    /// and agents who read the list, such as `button` and `Save`.
    pub fn new(
        id: impl Into<String>,
        role: impl Into<String>,
        name: impl Into<String>,
        bounds: Rect,
    ) -> Self {
        Self {
            id: id.into(),
            role: role.into(),
            name: name.into(),
            bounds,
            state: Value::Null,
        }
    }

    /// What a test wants to know about it, such as `json!({ "checked": true })`.
    pub fn state(mut self, state: impl Into<Value>) -> Self {
        self.state = state.into();
        self
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "role": self.role, "name": self.name,
            "bounds": self.bounds.to_json(), "state": self.state
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    Click(String),
    /// Two clicks in a row, as on a row of a list.
    DoubleClick(String),
    Hover(String),
    /// Presses the button and does not release it.
    MouseDown(String),
    Focus(String),
    /// Adds at the text cursor.
    Type(String),
    /// Replaces the text that is in a control. May be empty.
    Set {
        id: String,
        text: String,
    },
    Key(String),
    Scroll {
        dx: i32,
        dy: i32,
    },
    Resize {
        width: u32,
        height: u32,
    },
    /// Show the dark or the light look, without a change to Windows. For an app
    /// that can: `winstage looks` then shows both.
    Theme {
        dark: bool,
    },
}

impl Action {
    /// The control it acts on, if it needs one.
    pub fn control(&self) -> Option<&str> {
        match self {
            Self::Click(id)
            | Self::DoubleClick(id)
            | Self::Hover(id)
            | Self::MouseDown(id)
            | Self::Focus(id)
            | Self::Set { id, .. } => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
    Action(Action),
    Wait(Duration),
    Picture(PathBuf),
}

impl FromStr for Step {
    type Err = Box<dyn std::error::Error + Send + Sync>;

    fn from_str(step: &str) -> Result<Self> {
        if step.contains(['\r', '\n', '\0']) {
            return Err(invalid("a step must fit on one line and contain no NUL"));
        }
        let (kind, value) = step
            .split_once(':')
            .ok_or_else(|| invalid("expected a step in name:value form"))?;
        if kind != "type" && value.is_empty() {
            return Err(invalid(format!("{kind} requires a value")));
        }
        Ok(Self::Action(match kind {
            "click" => Action::Click(value.into()),
            "double-click" => Action::DoubleClick(value.into()),
            "hover" => Action::Hover(value.into()),
            "mouse-down" => Action::MouseDown(value.into()),
            "press" => {
                return Err(invalid(
                    "there is no step press. Use click:ID, or mouse-down:ID to hold the button",
                ));
            }
            "focus" => Action::Focus(value.into()),
            "type" => Action::Type(value.into()),
            "set" => {
                let (id, text) = value
                    .split_once('=')
                    .filter(|(id, _)| !id.is_empty())
                    .ok_or_else(|| invalid("expected set:ID=TEXT"))?;
                Action::Set {
                    id: id.into(),
                    text: text.into(),
                }
            }
            "key" => Action::Key(value.into()),
            "scroll" => {
                let (dx, dy) = value
                    .split_once(',')
                    .ok_or_else(|| invalid("expected scroll:DX,DY"))?;
                Action::Scroll {
                    dx: dx.parse()?,
                    dy: dy.parse()?,
                }
            }
            "resize" => {
                let (width, height) = value
                    .split_once('x')
                    .ok_or_else(|| invalid("expected resize:WxH"))?;
                let (width, height) = (width.parse()?, height.parse()?);
                if width == 0 || height == 0 || width > i32::MAX as u32 || height > i32::MAX as u32
                {
                    return Err(invalid(
                        "resize dimensions must be positive signed 32-bit integers",
                    ));
                }
                Action::Resize { width, height }
            }
            "theme" => Action::Theme {
                dark: match value {
                    "dark" => true,
                    "light" => false,
                    _ => return Err(invalid("expected theme:dark or theme:light")),
                },
            },
            "wait" => return Ok(Self::Wait(Duration::from_millis(value.parse()?))),
            "picture" => {
                if !valid_picture_name(value) {
                    return Err(invalid("picture name must be a plain Windows file name"));
                }
                return Ok(Self::Picture(value.into()));
            }
            _ => return Err(invalid(format!("unknown step {kind:?}"))),
        }))
    }
}

pub(crate) fn valid_picture_name(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|ch| ch.is_control() || "<>:\"/\\|?*".contains(ch))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

impl Display for Step {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Action(action) => Display::fmt(action, f),
            Self::Wait(duration) => write!(f, "wait:{}", duration.as_millis()),
            Self::Picture(name) => write!(f, "picture:{}", name.display()),
        }
    }
}

impl Display for Action {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Click(id) => write!(f, "click:{id}"),
            Self::DoubleClick(id) => write!(f, "double-click:{id}"),
            Self::Hover(id) => write!(f, "hover:{id}"),
            Self::MouseDown(id) => write!(f, "mouse-down:{id}"),
            Self::Focus(id) => write!(f, "focus:{id}"),
            Self::Type(text) => write!(f, "type:{text}"),
            Self::Set { id, text } => write!(f, "set:{id}={text}"),
            Self::Key(name) => write!(f, "key:{name}"),
            Self::Scroll { dx, dy } => write!(f, "scroll:{dx},{dy}"),
            Self::Resize { width, height } => write!(f, "resize:{width}x{height}"),
            Self::Theme { dark: true } => write!(f, "theme:dark"),
            Self::Theme { dark: false } => write!(f, "theme:light"),
        }
    }
}

/// What winstage needs to know about the app: usually a small type that holds
/// the window's handle, not the app itself. Called on the UI thread.
pub trait Driver {
    fn controls(&self) -> Vec<Control>;
    /// An app that draws its controls in a window can pass this on to [`crate::send`].
    fn perform(&self, action: &Action) -> Result<()>;
    /// Ask for a new frame, drawn as usual, now or soon. A probe hook saves it.
    fn paint(&self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_double_click_names_its_control() {
        let Ok(Step::Action(action)) = "double-click:row: 1".parse() else {
            panic!("no action");
        };
        assert_eq!(action, Action::DoubleClick("row: 1".into()));
        assert_eq!(action.control(), Some("row: 1"));
        assert_eq!(action.to_string(), "double-click:row: 1");
        assert!("double-click:".parse::<Step>().is_err());
    }

    #[test]
    fn set_takes_any_text_and_none() {
        for (step, wanted) in [("set:a=b=c d", "b=c d"), ("set:a=", "")] {
            let Ok(Step::Action(action)) = step.parse() else {
                panic!("{step} is no action");
            };
            assert_eq!(action.to_string(), step);
            assert_eq!(action.control(), Some("a"));
            assert!(matches!(action, Action::Set { text, .. } if text == wanted));
        }
        for wrong in ["set:a", "set:=b", "set:"] {
            assert!(wrong.parse::<Step>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn press_names_the_step_that_took_its_place() {
        let error = "press:a".parse::<Step>().unwrap_err().to_string();
        assert!(error.contains("mouse-down:ID"), "{error}");
    }

    #[test]
    fn a_theme_is_dark_or_light() {
        for step in ["theme:dark", "theme:light"] {
            assert_eq!(step.parse::<Step>().unwrap().to_string(), step);
        }
        assert!("theme:blue".parse::<Step>().is_err());
    }
}
