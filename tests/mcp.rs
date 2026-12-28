//! The protocol of `winstage mcp`. No test here starts an app or a session, so
//! they can run anywhere. Those with an app are in tests/support/mcp_tests.rs.

#![cfg(windows)]

use std::{
    process::Command,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

#[path = "support/mcp_client.rs"]
mod client;

use client::Client;

fn start() -> Client {
    Client::start(&mut Command::new(env!("CARGO_BIN_EXE_winstage")))
}

fn error_code(answer: &Value) -> i64 {
    assert_eq!(answer.get("result"), None, "{answer}");
    answer["error"]["code"].as_i64().unwrap()
}

#[test]
fn a_client_without_a_greeting() {
    let mut client = start();
    let about = client.ask("server/discover", json!({}))["result"].take();
    assert_eq!(about["resultType"], "complete");
    assert_eq!(about["supportedVersions"][0], "2026-07-28");
    assert_eq!(about["capabilities"], json!({ "tools": {} }));
    assert_eq!(about["cacheScope"], "public");
    assert!(about["ttlMs"].is_u64());
    let server = &about["_meta"]["io.modelcontextprotocol/serverInfo"];
    assert_eq!(server["name"], "winstage");

    let list = client.ask("tools/list", json!({}))["result"].take();
    assert_eq!(list["resultType"], "complete");
    assert!(list["ttlMs"].is_u64() && list["cacheScope"] == "public");
    assert_eq!(names(&list), ["open", "do", "look", "keep", "close"]);

    let id = client.send("subscriptions/listen", json!({ "notifications": {} }));
    let told = client.read();
    assert_eq!(told["method"], "notifications/subscriptions/acknowledged");
    let meta = &told["params"]["_meta"];
    assert_eq!(meta["io.modelcontextprotocol/subscriptionId"], id);
    assert_eq!(error_code(&client.ask("ping", json!({}))), -32601);
}

fn names(list: &Value) -> Vec<&str> {
    let tools = list["tools"].as_array().unwrap().iter();
    tools.map(|tool| tool["name"].as_str().unwrap()).collect()
}

#[test]
fn a_client_with_a_greeting() {
    for (wanted, given) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-06-18", "2025-06-18"),
        ("2024-11-05", "2024-11-05"),
        ("1999-01-01", "2025-11-25"),
        // Known, but not with a greeting.
        ("2026-07-28", "2025-11-25"),
    ] {
        let mut client = start();
        client.modern = false;
        let params = json!({
            "protocolVersion": wanted, "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" },
        });
        let greeting = client.ask("initialize", params)["result"].take();
        assert_eq!(greeting["protocolVersion"], given);
        assert_eq!(greeting["serverInfo"]["name"], "winstage");
        assert_eq!(greeting["capabilities"], json!({ "tools": {} }));
        client.write(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        let list = client.ask("tools/list", json!({}))["result"].take();
        assert_eq!(names(&list).len(), 5);
        assert_eq!(list.as_object().unwrap().len(), 1, "{list}");
        assert_eq!(client.ask("ping", json!({}))["result"], json!({}));
        assert_eq!(
            error_code(&client.ask("server/discover", json!({}))),
            -32601
        );
    }
}

#[test]
fn versions_that_do_not_fit() {
    let mut client = start();
    client.modern = false;
    // Neither a greeting nor a version.
    assert_eq!(error_code(&client.ask("tools/list", json!({}))), -32602);
    let version = "io.modelcontextprotocol/protocolVersion";
    let later = client.ask(
        "server/discover",
        json!({ "_meta": { version: "2099-01-01" } }),
    );
    assert_eq!(error_code(&later), -32022);
    assert_eq!(later["error"]["data"]["requested"], "2099-01-01");
    assert_eq!(later["error"]["data"]["supported"][0], "2026-07-28");
    let bare = client.ask("tools/list", json!({ "_meta": { version: "2026-07-28" } }));
    assert_eq!(error_code(&bare), -32602);
}

#[test]
fn malformed_lines_are_refused_and_the_next_one_is_answered() {
    let mut client = start();
    let deep = [vec![b'['; 5000], vec![b']'; 5000]].concat();
    for (line, code) in [
        (&b"hello"[..], -32700),
        (b"{\"jsonrpc\":\"2.0\",\"id\":1,", -32700),
        (b"\xff\xfe{}", -32700),
        (&deep, -32700),
        (b"7", -32600),
        (br#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#, -32600),
        (br#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, -32600),
        (br#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#, -32600),
        (br#"{"jsonrpc":"2.0","id":1,"method":5}"#, -32600),
        (br#"{"id":1,"method":"ping"}"#, -32600),
    ] {
        client.write(line);
        let answer = client.read();
        assert_eq!(error_code(&answer), code, "{answer}");
        assert_eq!(answer["id"], Value::Null);
    }
    // None of these gets an answer.
    for line in [
        &b""[..],
        b"  \r",
        br#"{"jsonrpc":"2.0","method":"notifications/unknown"}"#,
        br#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"close"}}"#,
        br#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":9}}"#,
        br#"{"jsonrpc":"2.0","id":4,"result":{}}"#,
    ] {
        client.write(line);
    }
    client.assert_silent();
    // An ID comes back as it was.
    client.write(br#"{"jsonrpc":"2.0","id":"a \"b\"","method":"ping"}"#);
    assert_eq!(client.read()["id"], "a \"b\"");
    assert_eq!(error_code(&client.ask("tools/nothing", json!({}))), -32601);
}

#[test]
fn wrong_calls_say_what_is_right() {
    let mut client = start();
    let unknown = client.ask("tools/call", json!({ "name": "run" }));
    assert_eq!(error_code(&unknown), -32602);
    let list = client.ask("tools/call", json!({ "name": "look", "arguments": [] }));
    assert_eq!(error_code(&list), -32602);
    for (tool, arguments, part) in [
        ("open", json!({}), "app is missing"),
        ("open", json!({ "app": "no such.exe" }), "Build it first"),
        (
            "open",
            json!({ "app": "cmd", "args": "/c" }),
            "list of texts",
        ),
        (
            "open",
            json!({ "app": "cmd", "env": { "WINSTAGE_PIPE": "x" } }),
            "set by winstage itself",
        ),
        (
            "open",
            json!({ "app": "cmd", "name": "A b" }),
            "cannot be called",
        ),
        ("open", json!({ "app": "cmd", "size": 1 }), "It takes app"),
        ("look", json!({}), "session is missing"),
        (
            "look",
            json!({ "session": "a", "all": "yes" }),
            "true or false",
        ),
        ("look", json!({ "session": "a", "sizes": "big" }), "480x360"),
        (
            "look",
            json!({ "session": "a", "sizes": "auto", "find": "b" }),
            "do not go together",
        ),
        ("do", json!({ "session": "a", "steps": [] }), "use look"),
        (
            "do",
            json!({ "session": "a", "steps": ["press:a"] }),
            "mouse-down:ID",
        ),
        (
            "do",
            json!({ "session": 5, "steps": ["key:A"] }),
            "session must be a text",
        ),
        ("keep", json!({ "session": "a" }), "name is missing"),
        ("keep", json!({ "session": "a", "name": "..\\x" }), ".."),
        (
            "close",
            json!({ "session": "a", "picture": true }),
            "no argument \"picture\"",
        ),
        ("look", json!({ "session": "never-opened" }), "is open"),
        ("close", json!({ "session": "never-opened" }), "is open"),
    ] {
        let told = client.tool(tool, arguments.clone());
        // Clients show no pictures of an error.
        let error = told.error && told.pictures.is_empty();
        assert!(error, "{tool} {arguments}");
        assert!(
            told.text.contains(part),
            "{tool} {arguments}: {}",
            told.text
        );
    }
}

#[test]
fn it_ends_with_its_input() {
    let mut client = start();
    client.ask("tools/list", json!({}));
    client.input = None;
    let start = Instant::now();
    while client.server.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(client.server.wait().unwrap().success());
}

/// An agent pays for these before it has used anything.
#[test]
fn the_list_of_tools_stays_small() {
    let mut client = start();
    let list = client.ask("tools/list", json!({}))["result"]["tools"].take();
    let size = list.to_string().len();
    let about = client.ask("server/discover", json!({}));
    let instructions = about["result"]["instructions"].as_str().unwrap().len();
    println!("tools {size} bytes, instructions {instructions} bytes");
    assert!(size < 4000, "{size}");
    // Codex may show no more.
    assert!(instructions <= 512, "{instructions}");
}
