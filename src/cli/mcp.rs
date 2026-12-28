//! `winstage mcp`: the sessions as tools for a coding agent, over the Model
//! Context Protocol. Each line on stdin and stdout is one JSON-RPC message.
//!
//! The protocol has two forms. Since 2026-07-28 every request says its version
//! and there is no greeting. Before that, `initialize` came first. Clients of
//! both kinds are about, so this knows both.

use std::{
    collections::HashMap,
    io::{BufRead, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        mpsc::{Sender, channel},
    },
    time::Duration,
};

use serde_json::{Map, Value, json};
use winstage::Result;

use super::{
    Answer, COULD_NOT_RUN, HARMED,
    args::{self, CloseRequest, Command, DoRequest, KeepRequest, LookRequest, LooksRequest},
    error, harmed, text,
};
use crate::{
    checks::kept,
    report::base64,
    session::{
        client::{self, Harmed, Open},
        find_app,
        host::{lock, now},
    },
};

const MODERN: &str = "2026-07-28";
/// Those with a greeting, the latest first. 2025-03-26 is left out: it asks a
/// server to take several messages in one line.
const LEGACY: [&str; 3] = ["2025-11-25", "2025-06-18", "2024-11-05"];

/// Some clients show an agent only the first 512 letters.
const INSTRUCTIONS: &str = "Try out a Windows app without showing it to the person at this PC. \
open it, do steps and checks, read what changed, and close it before you build it again. \
A line that begins with \"problem:\" is a mistake in the app or in your step. \
Where an answer names a command, such as winstage look --all, use the tool of that name. \
If an answer begins with STOP, make no more calls and tell the person. \
Browsers, Electron and Store apps are refused.";

const TOOLS: &str = include_str!("mcp-tools.json");

/// A larger picture is only named. Models take up to 5 MB of base64.
const LARGEST_PICTURE: usize = 3_500_000;

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const NO_METHOD: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const UNSUPPORTED_VERSION: i32 = -32022;

/// Answers requests until stdin ends. The caller must then end this process:
/// that ends the sessions it has opened, too.
pub fn serve() -> Result<()> {
    let mut server = Server {
        shared: Arc::new(Shared {
            started: now(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut input = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if !line.trim_ascii().is_empty() {
            server.take(&line);
        }
    }
}

/// Something wrong with a request itself. What goes wrong in a tool is an
/// answer of that tool, since only that is sure to reach the agent.
struct Refusal {
    code: i32,
    message: String,
    data: Option<Value>,
}

fn refusal(code: i32, message: impl Into<String>) -> Refusal {
    Refusal {
        code,
        message: message.into(),
        data: None,
    }
}

fn refuse<T>(code: i32, message: impl Into<String>) -> std::result::Result<T, Refusal> {
    Err(refusal(code, message))
}

#[derive(Default)]
struct Server {
    shared: Arc<Shared>,
    /// The client has sent `initialize`.
    greeted: bool,
    /// The calls for each session, in the order they came. Sessions do not wait
    /// for each other.
    queues: HashMap<String, Sender<Job>>,
}

struct Job {
    id: Value,
    modern: bool,
    call: Call,
}

/// What the threads that run tools share.
#[derive(Default)]
struct Shared {
    /// The IDs of calls without an answer yet, and whether each was cancelled.
    running: Mutex<HashMap<String, bool>>,
    /// What reached the user's desktop. Nothing goes on after that.
    harm: Mutex<Option<String>>,
    /// In seconds since 1970, as in the notes of sessions.
    started: u64,
}

impl Server {
    fn take(&mut self, line: &[u8]) {
        let message: Value = match serde_json::from_slice(line) {
            Ok(message) => message,
            Err(cause) => {
                let message = format!("this line is not JSON: {cause}");
                return send_refusal(&Value::Null, refusal(PARSE_ERROR, message));
            }
        };
        let id = message.get("id");
        let method = message["method"].as_str();
        if method.is_none() && (message.get("result").is_some() || message.get("error").is_some()) {
            // An answer, but nothing was asked.
            return;
        }
        let is_id = |id: &Value| id.is_string() || id.is_i64() || id.is_u64();
        let fits = message["jsonrpc"] == "2.0" && id.is_none_or(is_id);
        let Some(method) = method.filter(|_| fits) else {
            let message = "this is not a JSON-RPC 2.0 request";
            return send_refusal(&Value::Null, refusal(INVALID_REQUEST, message));
        };
        let params = &message["params"];
        let Some(id) = id else {
            if method == "notifications/cancelled" {
                self.shared.cancel(&params["requestId"]);
            }
            return;
        };
        match self.answer(id, method, params) {
            Ok(Some(result)) => send(&json!({ "jsonrpc": "2.0", "id": id, "result": result })),
            // It comes later.
            Ok(None) => {}
            Err(refusal) => send_refusal(id, refusal),
        }
    }

    fn answer(
        &mut self,
        id: &Value,
        method: &str,
        params: &Value,
    ) -> std::result::Result<Option<Value>, Refusal> {
        let modern = method != "initialize" && self.is_modern(method, params)?;
        let result = match method {
            "initialize" => {
                self.greeted = true;
                let wanted = params["protocolVersion"].as_str();
                let version = LEGACY.iter().find(|&&version| Some(version) == wanted);
                json!({
                    "protocolVersion": version.unwrap_or(&LEGACY[0]),
                    "capabilities": { "tools": {} },
                    "serverInfo": about(),
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" if !modern => json!({}),
            "server/discover" if modern => json!({
                "supportedVersions": versions(),
                "capabilities": { "tools": {} },
                "instructions": INSTRUCTIONS,
                "ttlMs": 3_600_000,
                "cacheScope": "public",
            }),
            "tools/list" => {
                let mut result = json!({ "tools": tools() });
                if modern {
                    result["ttlMs"] = json!(3_600_000);
                    result["cacheScope"] = json!("public");
                }
                result
            }
            "tools/call" => {
                self.call(id, params, modern)?;
                return Ok(None);
            }
            "subscriptions/listen" if modern => {
                // Nothing here ever changes, so nothing follows.
                send(&json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/subscriptions/acknowledged",
                    "params": {
                        "_meta": { "io.modelcontextprotocol/subscriptionId": id },
                        "notifications": {},
                    },
                }));
                return Ok(None);
            }
            _ => return refuse(NO_METHOD, format!("no method {method:?}")),
        };
        Ok(Some(dressed(result, modern)))
    }

    /// Whether a request is of the form without a greeting.
    fn is_modern(&self, method: &str, params: &Value) -> std::result::Result<bool, Refusal> {
        let field = |name: &str| params["_meta"].get(format!("io.modelcontextprotocol/{name}"));
        match field("protocolVersion") {
            None if self.greeted || method == "ping" => Ok(false),
            None => refuse(
                INVALID_PARAMS,
                "_meta has no io.modelcontextprotocol/protocolVersion, and there was no initialize",
            ),
            Some(version) if version != MODERN => Err(Refusal {
                code: UNSUPPORTED_VERSION,
                message: "Unsupported protocol version".into(),
                data: Some(json!({ "supported": versions(), "requested": version })),
            }),
            Some(_) if !field("clientCapabilities").is_some_and(Value::is_object) => refuse(
                INVALID_PARAMS,
                "_meta has no io.modelcontextprotocol/clientCapabilities",
            ),
            Some(_) => Ok(true),
        }
    }

    fn call(
        &mut self,
        id: &Value,
        params: &Value,
        modern: bool,
    ) -> std::result::Result<(), Refusal> {
        let name = params["name"].as_str().unwrap_or_default();
        let known = tools();
        let Some(tool) = known.iter().find(|tool| tool["name"] == name) else {
            return refuse(INVALID_PARAMS, format!("no tool {name:?}"));
        };
        let arguments = match params.get("arguments") {
            None => Map::new(),
            Some(Value::Object(arguments)) => arguments.clone(),
            Some(_) => return refuse(INVALID_PARAMS, "arguments must be an object"),
        };
        let call = match Call::read(tool, arguments) {
            Ok(call) => call,
            Err(cause) => {
                let result = dressed(failure(&cause.to_string()), modern);
                send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                return Ok(());
            }
        };
        lock(&self.shared.running).insert(id.to_string(), false);
        let queue = self.queues.entry(call.queue()).or_insert_with(|| {
            let (sender, jobs) = channel::<Job>();
            let shared = self.shared.clone();
            std::thread::spawn(move || {
                for job in jobs {
                    shared.work(job);
                }
            });
            sender
        });
        let job = Job {
            id: id.clone(),
            modern,
            call,
        };
        let _ = queue.send(job);
        Ok(())
    }
}

impl Shared {
    fn cancel(&self, id: &Value) {
        if let Some(cancelled) = lock(&self.running).get_mut(&id.to_string()) {
            *cancelled = true;
        }
    }

    /// Runs one tool and sends its answer. A step that has begun is not stopped
    /// when the call is cancelled, since that would end the app.
    fn work(&self, job: Job) {
        let id = job.id.to_string();
        let mut done = None;
        if lock(&self.running).get(&id) == Some(&false) {
            let run = catch_unwind(AssertUnwindSafe(|| self.run(&job.call)));
            done = Some(
                run.unwrap_or_else(|_| (failure("winstage itself failed. This is a bug"), None)),
            );
        }
        let cancelled = lock(&self.running).remove(&id) != Some(false);
        match done {
            Some((result, _)) if !cancelled => {
                let result = dressed(result, job.modern);
                send(&json!({ "jsonrpc": "2.0", "id": job.id, "result": result }));
            }
            // Nobody has heard of the session.
            Some((_, Some(session))) => {
                self.run(&Call::close(session));
            }
            _ => {}
        }
    }

    /// The tool's answer, and the session if it has opened one.
    fn run(&self, call: &Call) -> (Value, Option<String>) {
        let closing = matches!(call.command, Command::Close(_));
        if let Some(harm) = lock(&self.harm).as_ref().filter(|_| !closing) {
            let told = format!(
                "STOP. winstage does nothing more since this happened: {harm}\nTell the person at this PC. If they want to go on, they can restart this MCP server."
            );
            return (failure(&told), None);
        }
        let answer = match super::answer(&call.command) {
            Ok(Some(answer)) => answer,
            Ok(None) => return (failure("this tool has no answer"), None),
            Err(cause) if cause.is::<Harmed>() => {
                let at = cause.downcast_ref::<Harmed>().and_then(|harm| harm.at);
                if at.is_some_and(|at| at < self.started) {
                    // The person has restarted the server since, to go on.
                    let told = format!(
                        "This session is over. Before this server started, this had happened: {cause}\nTell the person if they do not know it yet. To go on, open the app again."
                    );
                    return (failure(&told), None);
                }
                harmed(&cause.to_string())
            }
            Err(cause) => return (failure(&format!("{cause}{}", call.others())), None),
        };
        let told = match call.command {
            Command::Open(_) if answer.code < COULD_NOT_RUN => text::of_open(&answer.fields),
            _ => text::of(&answer.fields),
        };
        if answer.code == HARMED {
            let harm = answer.fields["user_desktop"].as_str().unwrap_or_default();
            *lock(&self.harm) = Some(harm.into());
            let told = format!("STOP. Make no more calls. Exit code 3.\n{told}");
            return (failure(&told), None);
        }
        if answer.code == COULD_NOT_RUN {
            return (failure(&told), None);
        }
        call.result(&answer, told)
    }
}

/// One call of a tool, read and checked.
struct Call {
    command: Command,
    /// The agent wants to see the picture.
    picture: bool,
}

impl Call {
    fn read(tool: &Value, fields: Map<String, Value>) -> Result<Self> {
        let mut arguments = Arguments { tool, fields };
        let picture = arguments.flag("picture")?;
        let mut session = None;
        if !tool["inputSchema"]["properties"]["session"].is_null() {
            session = Some(args::session_name(arguments.needed("session")?)?);
        }
        let command = match tool["name"].as_str() {
            Some("open") => {
                let name = arguments.text("name")?;
                Command::Open(Open {
                    app: find_app(arguments.needed("app")?.as_ref())?,
                    args: arguments
                        .list("args")?
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                    name: name.map(args::session_name).transpose()?,
                    idle: Duration::from_secs(600),
                    wait: Duration::from_secs(20),
                    env: arguments.variables("env")?,
                    owned: true,
                })
            }
            Some("do") => {
                let steps = arguments.list("steps")?;
                let steps: Vec<_> = steps
                    .iter()
                    .map(|step| args::parse_step(step, ""))
                    .collect::<Result<_>>()?;
                if steps.is_empty() {
                    return Err(error("steps is empty. To only see the app, use look"));
                }
                args::check_picture_names(&steps)?;
                // Checks alone can also be made of an app that has ended.
                let only_checks = !picture && steps.iter().all(|step| step.check().is_some());
                let request = DoRequest { session, steps };
                if only_checks {
                    Command::Expect(request)
                } else {
                    Command::Do(request)
                }
            }
            Some("look") => {
                let find = arguments.text("find")?;
                let all = arguments.flag("all")?;
                match arguments.text("sizes")? {
                    Some(_) if find.is_some() => {
                        return Err(error("find and sizes do not go together"));
                    }
                    Some(sizes) => Command::Looks(LooksRequest {
                        session,
                        steps: Vec::new(),
                        sizes: match sizes.as_str() {
                            "auto" => Vec::new(),
                            sizes => args::sizes(sizes)?,
                        },
                    }),
                    None => Command::Look(LookRequest { session, find, all }),
                }
            }
            Some("keep") => {
                let name = arguments.needed("name")?;
                kept::check_name(&name)?;
                Command::Keep(KeepRequest { session, name })
            }
            _ => Command::Close(CloseRequest {
                names: session.into_iter().collect(),
                all: false,
            }),
        };
        arguments.end()?;
        Ok(Self { command, picture })
    }

    fn close(session: String) -> Self {
        Self {
            command: Command::Close(CloseRequest {
                names: vec![session],
                all: false,
            }),
            picture: false,
        }
    }

    /// Calls with the same text here wait for each other.
    fn queue(&self) -> String {
        match &self.command {
            Command::Open(open) => open.app.to_string_lossy().to_lowercase(),
            _ => self.session().unwrap_or_default().into(),
        }
    }

    fn session(&self) -> Option<&str> {
        match &self.command {
            Command::Look(LookRequest { session, .. })
            | Command::Looks(LooksRequest { session, .. })
            | Command::Keep(KeepRequest { session, .. })
            | Command::Do(DoRequest { session, .. })
            | Command::Expect(DoRequest { session, .. }) => session.as_deref(),
            Command::Close(close) => close.names.first().map(String::as_str),
            _ => None,
        }
    }

    /// The sessions that are open, for an agent that has lost the name.
    fn others(&self) -> String {
        let Some(session) = self.session() else {
            return String::new();
        };
        let open = client::all().unwrap_or_default();
        if open.is_empty() || open.iter().any(|open| open.name == session) {
            return String::new();
        }
        let names: Vec<_> = open.into_iter().map(|open| open.name).collect();
        format!("\nOpen now: {}", names.join(", "))
    }

    fn result(&self, answer: &Answer, mut told: String) -> (Value, Option<String>) {
        let fields = &answer.fields;
        let mut opened = None;
        // If the app has ended already, there is nothing to name.
        if matches!(self.command, Command::Open(_))
            && !fields.contains_key("why")
            && let Some(session) = fields.get("session").and_then(Value::as_str)
        {
            opened = Some(session.to_string());
        }
        let mut images = Vec::new();
        for path in self.pictures(fields) {
            match std::fs::read(path) {
                Ok(png) if png.len() <= LARGEST_PICTURE => images.push(
                    json!({ "type": "image", "data": base64(&png), "mimeType": "image/png" }),
                ),
                Ok(_) => told.push_str(&format!("too large to send: {path}\n")),
                Err(cause) => told.push_str(&format!("cannot read {path}: {cause}\n")),
            }
        }
        let mut content = vec![json!({ "type": "text", "text": told })];
        content.extend(images);
        // Not `isError`, even if a check failed: the tool did its work, and
        // clients drop the pictures of an error.
        (json!({ "content": content }), opened)
    }

    /// Those to send. Without the one that shows where a kept picture differs,
    /// or the one of all sizes, the answer would say too little.
    fn pictures<'a>(&self, fields: &'a Map<String, Value>) -> Vec<&'a str> {
        let list = |name: &str| fields.get(name).and_then(Value::as_array);
        let mut pictures: Vec<_> = list("checks")
            .into_iter()
            .flatten()
            .filter_map(|check| check["picture"].as_str())
            .collect();
        if self.picture || matches!(self.command, Command::Looks(_)) {
            pictures.extend(
                list("pictures")
                    .into_iter()
                    .flatten()
                    .filter_map(|picture| picture["picture"].as_str()),
            );
        }
        if self.picture {
            pictures.extend(fields.get("picture").and_then(Value::as_str));
        }
        pictures
    }
}

/// The arguments of a call. Each is taken out, so what is left is unknown.
struct Arguments<'a> {
    tool: &'a Value,
    fields: Map<String, Value>,
}

impl Arguments<'_> {
    fn take(&mut self, name: &str) -> Option<Value> {
        // Some clients send null for what was left out.
        self.fields.remove(name).filter(|value| !value.is_null())
    }

    fn text(&mut self, name: &str) -> Result<Option<String>> {
        match self.take(name) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(other) => Err(error(format!("{name} must be a text, not {other}"))),
        }
    }

    fn needed(&mut self, name: &str) -> Result<String> {
        self.text(name)?
            .ok_or_else(|| error(format!("{name} is missing")))
    }

    fn flag(&mut self, name: &str) -> Result<bool> {
        // A tool without it is left to `end`.
        if self.tool["inputSchema"]["properties"][name].is_null() {
            return Ok(false);
        }
        match self.take(name) {
            None => Ok(false),
            Some(Value::Bool(flag)) => Ok(flag),
            Some(other) => Err(error(format!("{name} must be true or false, not {other}"))),
        }
    }

    fn list(&mut self, name: &str) -> Result<Vec<String>> {
        let wrong = |value: &Value| error(format!("{name} must be a list of texts, not {value}"));
        match self.take(name) {
            None => Ok(Vec::new()),
            Some(Value::Array(values)) => values
                .iter()
                .map(|value| value.as_str().map(Into::into).ok_or_else(|| wrong(value)))
                .collect(),
            Some(other) => Err(wrong(&other)),
        }
    }

    fn variables(&mut self, name: &str) -> Result<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
        let wrong = |value: &Value| error(format!("{name} must be names with texts, not {value}"));
        match self.take(name) {
            None => Ok(Vec::new()),
            Some(Value::Object(variables)) => variables
                .iter()
                .map(|(key, value)| {
                    let value = value.as_str().ok_or_else(|| wrong(value))?;
                    args::variable_from(&format!("{key}={value}"))
                })
                .collect(),
            Some(other) => Err(wrong(&other)),
        }
    }

    fn end(self) -> Result<()> {
        let Some(name) = self.fields.keys().next() else {
            return Ok(());
        };
        let known = self.tool["inputSchema"]["properties"].as_object();
        let known: Vec<_> = known.into_iter().flat_map(Map::keys).cloned().collect();
        Err(error(format!(
            "{} has no argument {name:?}. It takes {}",
            self.tool["name"].as_str().unwrap_or_default(),
            known.join(", ")
        )))
    }
}

fn tools() -> Vec<Value> {
    serde_json::from_str(TOOLS).unwrap_or_default()
}

fn versions() -> Vec<&'static str> {
    [MODERN].into_iter().chain(LEGACY).collect()
}

fn about() -> Value {
    json!({ "name": "winstage", "version": env!("CARGO_PKG_VERSION") })
}

/// A result with what the newer form asks for in each.
fn dressed(mut result: Value, modern: bool) -> Value {
    if modern {
        result["resultType"] = json!("complete");
        result["_meta"] = json!({ "io.modelcontextprotocol/serverInfo": about() });
    }
    result
}

fn failure(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

fn send_refusal(id: &Value, refusal: Refusal) {
    let mut error = json!({ "code": refusal.code, "message": refusal.message });
    if let Some(data) = refusal.data {
        error["data"] = data;
    }
    send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
}

/// One message in one piece, whatever other threads send. If nobody reads any
/// more, this process is of no use, and its end ends the sessions.
fn send(message: &Value) {
    let mut out = std::io::stdout().lock();
    let written = out.write_all(format!("{message}\n").as_bytes());
    if written.and_then(|()| out.flush()).is_err() {
        std::process::exit(COULD_NOT_RUN.into());
    }
}
