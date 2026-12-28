//! A client that talks to `winstage mcp` as a coding agent's tool does.

use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    time::Duration,
};

use serde_json::{Value, json};

pub struct Client {
    pub server: Child,
    /// `None` once the client has gone.
    pub input: Option<ChildStdin>,
    lines: Receiver<String>,
    last_id: u64,
    /// Whether requests say their version, which is the newer form.
    pub modern: bool,
}

impl Client {
    pub fn start(command: &mut Command) -> Self {
        let mut server = command
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(server.stdout.take().unwrap());
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in output.lines() {
                let _ = sender.send(line.unwrap());
            }
        });
        Self {
            input: server.stdin.take(),
            server,
            lines,
            last_id: 0,
            modern: true,
        }
    }

    pub fn write(&mut self, line: &[u8]) {
        let input = self.input.as_mut().unwrap();
        input.write_all(line).unwrap();
        input.write_all(b"\n").unwrap();
    }

    /// The next message. Anything else on stdout fails here.
    pub fn read(&self) -> Value {
        let line = self.lines.recv_timeout(Duration::from_secs(90)).unwrap();
        let message: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line}"));
        assert_eq!(message["jsonrpc"], "2.0", "{line}");
        message
    }

    pub fn assert_silent(&self) {
        let more = self.lines.recv_timeout(Duration::from_millis(300));
        assert_eq!(more, Err(RecvTimeoutError::Timeout));
    }

    /// Sends a request, and returns its ID.
    pub fn send(&mut self, method: &str, mut params: Value) -> u64 {
        self.last_id += 1;
        if self.modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            });
        }
        let request =
            json!({ "jsonrpc": "2.0", "id": self.last_id, "method": method, "params": params });
        self.write(request.to_string().as_bytes());
        self.last_id
    }

    pub fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        let answer = self.read();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    pub fn tool(&mut self, name: &str, arguments: Value) -> Told {
        let params = json!({ "name": name, "arguments": arguments });
        let answer = self.ask("tools/call", params);
        Told::from(&answer["result"])
    }
}

/// What an agent sees of a tool's answer.
pub struct Told {
    pub error: bool,
    pub text: String,
    /// Each picture, in base64.
    pub pictures: Vec<String>,
}

impl Told {
    pub fn from(result: &Value) -> Self {
        let content = result["content"]
            .as_array()
            .unwrap_or_else(|| panic!("{result}"));
        assert_eq!(content[0]["type"], "text");
        let pictures = content[1..].iter().map(|picture| {
            assert_eq!(picture["type"], "image");
            assert_eq!(picture["mimeType"], "image/png");
            picture["data"].as_str().unwrap().to_string()
        });
        Self {
            error: result["isError"] == true,
            text: content[0]["text"].as_str().unwrap().into(),
            pictures: pictures.collect(),
        }
    }
}
