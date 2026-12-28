//! The way into an app that embeds the library: a pipe to the thread its
//! `Probe` runs. `src/steps.rs` lists the requests.

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use winstage::{Action, Control, Frame, PROBE_PROTOCOL, Rect, Result};

use crate::way::{Shot, Trust, Way, Window};

use super::{pipe::Listener, windows};

/// How long the app may take for one step before it counts as hung.
pub const LIMIT: Duration = Duration::from_secs(10);

pub struct Inside {
    ask: Sender<Value>,
    replies: Receiver<Reply>,
    connected: bool,
    /// The app closed the pipe, so it is ending.
    pub gone: bool,
    /// The answer to a request that took too long is still to come.
    late: bool,
    /// Given to the frame of the next picture, in a recording.
    pub label: String,
    /// When the last request began, in milliseconds on the clock of the recording.
    pub at: f64,
    /// How many frames could not be captured, and why the first one.
    pub lost: Option<(u64, String)>,
}

enum Reply {
    Hello(Value),
    Answer(Value, Option<Frame>),
    /// The app has closed its end, or will.
    Gone,
}

/// Whether this file of an app has the library in it. Windows files list their
/// sections at the start.
pub fn is_embedded(app: &Path) -> bool {
    let mut start = Vec::new();
    let read = File::open(app).and_then(|file| file.take(4096).read_to_end(&mut start));
    let name = b".wstage\0";
    read.is_ok() && start.windows(name.len()).any(|part| part == name)
}

impl Inside {
    /// Waits for an app to connect, without holding up the caller.
    pub fn listen(name: &str) -> Result<Self> {
        let listener = Listener::new(name, 1)?;
        let (ask, requests) = channel();
        let (reply, replies) = channel();
        std::thread::Builder::new()
            .name("app pipe".into())
            .spawn(move || {
                let _ = serve(listener, &requests, &reply);
                let _ = reply.send(Reply::Gone);
            })?;
        Ok(Self {
            ask,
            replies,
            connected: false,
            gone: false,
            late: false,
            label: String::new(),
            at: 0.0,
            lost: None,
        })
    }

    /// Whether the app has got in touch.
    pub fn connected(&mut self) -> Result<bool> {
        if self.connected {
            return Ok(true);
        }
        match self.replies.try_recv() {
            Ok(Reply::Hello(hello)) => {
                if let Some(error) = hello["error"].as_str() {
                    return Err(format!("the app cannot record: {error}").into());
                }
                let theirs = &hello["winstage"];
                if *theirs != PROBE_PROTOCOL {
                    return Err(format!(
                        "the app has another version of the winstage library in it (protocol {theirs}, this command has {}). Use the same version for both",
                        PROBE_PROTOCOL
                    )
                    .into());
                }
                self.connected = true;
                Ok(true)
            }
            Ok(_) | Err(TryRecvError::Disconnected) => Err("the app closed its pipe".into()),
            Err(TryRecvError::Empty) => Ok(false),
        }
    }

    /// Closes the recording and gives up the driver.
    pub fn finish(&mut self) -> Result<()> {
        self.request(json!({ "do": "finish" }), Duration::from_secs(30))
            .map(|_| ())
    }

    fn request(&mut self, request: Value, limit: Duration) -> Result<(Value, Option<Frame>)> {
        // With what is left of the one before, if that has not come.
        let end = Instant::now() + limit;
        if self.late {
            self.receive(limit)?;
        }
        if self.ask.send(request).is_err() {
            self.gone = true;
            return Err(GONE.into());
        }
        let (answer, frame) = self.receive(end.saturating_duration_since(Instant::now()))?;
        self.at = answer["at"].as_f64().unwrap_or(self.at);
        if let Some(count) = answer["failed"].as_u64() {
            let cause = answer["cause"].as_str().unwrap_or("no reason given");
            self.lost = Some((count, cause.into()));
        }
        match answer["error"].as_str() {
            Some(error) => Err(error.into()),
            None => Ok((answer, frame)),
        }
    }

    fn receive(&mut self, limit: Duration) -> Result<(Value, Option<Frame>)> {
        self.late = true;
        match self.replies.recv_timeout(limit) {
            Ok(Reply::Answer(answer, frame)) => {
                self.late = false;
                Ok((answer, frame))
            }
            Err(RecvTimeoutError::Timeout) => Err(format!(
                "the app has not answered for {} s. It hangs, or has not called Probe::start",
                limit.as_secs().max(1)
            )
            .into()),
            Ok(_) | Err(RecvTimeoutError::Disconnected) => {
                self.late = false;
                self.gone = true;
                Err(GONE.into())
            }
        }
    }
}

const GONE: &str = "the app's message loop has ended";

fn serve(listener: Listener, requests: &Receiver<Value>, reply: &Sender<Reply>) -> Result<()> {
    let mut pipe = BufReader::new(listener.accept_one()?);
    let read = |pipe: &mut BufReader<File>| -> Result<Value> {
        let mut line = String::new();
        pipe.read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    };
    let hello = read(&mut pipe)?;
    reply.send(Reply::Hello(hello))?;
    for request in requests {
        writeln!(pipe.get_mut(), "{request}")?;
        let answer = read(&mut pipe)?;
        if answer["closing"] == true {
            break;
        }
        let frame = match (answer["width"].as_u64(), answer["height"].as_u64()) {
            (Some(width), Some(height)) => {
                // The app limits it: a frame is made of memory it has.
                let mut bgra = vec![0; usize::try_from(width * height * 4)?];
                pipe.read_exact(&mut bgra)?;
                let dpi = [0, 1].map(|at| answer["dpi"][at].as_f64().unwrap_or(96.0) as f32);
                Some(Frame::from_bgra(width as u32, height as u32, dpi, bgra)?)
            }
            _ => None,
        };
        reply.send(Reply::Answer(answer, frame))?;
    }
    Ok(())
}

impl Way for Inside {
    fn windows(&mut self) -> Result<Vec<Window>> {
        windows()
    }

    fn controls(&mut self) -> Result<Vec<Control>> {
        let (answer, _) = self.request(json!({ "do": "controls" }), LIMIT)?;
        let controls = answer["controls"].as_array();
        Ok(controls.into_iter().flatten().map(control).collect())
    }

    fn perform(&mut self, action: &Action) -> Result<()> {
        let mut action = action.clone();
        if let Action::Click(id)
        | Action::DoubleClick(id)
        | Action::Hover(id)
        | Action::MouseDown(id)
        | Action::Focus(id)
        | Action::Set { id, .. } = &mut action
        {
            let controls = self.controls()?;
            *id = controls[resolve(&controls, id)?].id.clone();
            if matches!(action, Action::Set { .. }) && action.control().unwrap_or("").contains('=')
            {
                return Err("set: cannot name a control whose ID has a = in it".into());
            }
        }
        self.request(json!({ "do": "step", "step": action.to_string() }), LIMIT)?;
        Ok(())
    }

    fn picture(&mut self, window: Option<isize>) -> Result<Shot> {
        let request = json!({ "do": "picture", "label": self.label, "window": window });
        match self.request(request, LIMIT)? {
            (_, Some(frame)) => Ok(Shot {
                frame,
                trust: Trust::Good,
            }),
            _ => Err("the app sent no picture".into()),
        }
    }

    fn settle(&mut self, limit: Duration) -> Result<bool> {
        let request = json!({ "do": "settle", "ms": limit.as_millis() as u64 });
        let (answer, _) = self.request(request, limit + LIMIT)?;
        Ok(answer["settled"] == true)
    }

    // The session has the process.
    fn exited(&mut self) -> Option<u32> {
        None
    }
}

/// Which control is meant: by its ID, or by its name if only one has that.
pub fn resolve(controls: &[Control], text: &str) -> Result<usize> {
    let id = |control: &Control| control.id == text;
    let given = |control: &Control| control.state["automation_id"] == text;
    let known = controls.iter().position(id);
    if let Some(index) = known.or_else(|| controls.iter().position(given)) {
        return Ok(index);
    }
    let ids = |same: &dyn Fn(&Control) -> bool| -> Vec<&str> {
        let found = controls.iter().filter(|control| same(control));
        found.map(|control| control.id.as_str()).collect()
    };
    let is_named = |control: &Control| control.name.eq_ignore_ascii_case(text);
    let named = ids(&is_named);
    match named.len() {
        0 => {}
        1 => return Ok(controls.iter().position(is_named).unwrap_or_default()),
        _ => {
            return Err(format!(
                "{} controls are called {text:?}. Use an ID: {}",
                named.len(),
                named.join(", ")
            )
            .into());
        }
    }
    Err(crate::outside::missing(controls, text).into())
}

/// The other direction of [`Control::to_json`].
fn control(value: &Value) -> Control {
    let text = |name: &str| value[name].as_str().unwrap_or_default();
    let place = |name: &str| value["bounds"][name].as_i64().unwrap_or_default();
    let bounds = Rect::new(
        place("x") as i32,
        place("y") as i32,
        place("width") as u32,
        place("height") as u32,
    );
    Control::new(text("id"), text("role"), text("name"), bounds).state(value["state"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_is_meant_by_its_id_or_its_only_name() {
        let control =
            |id: &str, name: &str| Control::new(id, "button", name, Rect::new(0, 0, 1, 1));
        let controls = [
            control("save", "Save"),
            control("a", "Open"),
            control("b", "OK"),
            control("c", "ok"),
        ];
        let resolve = |text| {
            let found = resolve(&controls, text).map_err(|error| error.to_string());
            found.map(|index| controls[index].id.as_str())
        };
        assert_eq!(resolve("save").unwrap(), "save");
        assert_eq!(resolve("open").unwrap(), "a");
        assert!(resolve("OK").unwrap_err().contains("Use an ID: b, c"));
        assert!(resolve("sav").unwrap_err().contains("Did you mean save?"));
        assert!(
            resolve("x")
                .unwrap_err()
                .contains("There are save, a, b, c")
        );
    }

    #[test]
    fn controls_survive_the_pipe() {
        let state = json!({ "checked": true, "value": "ü" });
        let sent = Control::new("a", "button", "A \"b\"", Rect::new(-1, 2, 3, 4)).state(state);
        let sent = sent.to_json();
        assert_eq!(control(&sent).to_json(), sent);
    }
}
