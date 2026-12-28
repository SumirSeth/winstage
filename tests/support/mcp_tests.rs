//! `winstage mcp` with an app: what an agent does through its tools.

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use serde_json::json;

use super::{
    cases::{Case, assert_gone, command},
    client::{Client, Told},
    sessions::{app, ask, first_line, host_and_app, open},
};

pub const CASES: &[Case] = &[
    ("mcp_whole_loop", whole_loop),
    ("mcp_with_a_greeting", with_a_greeting),
    ("mcp_shares_sessions", shares_sessions),
    ("mcp_client_that_goes_away", client_that_goes_away),
    ("mcp_killed_server", killed_server),
    ("mcp_harm", harm),
    ("mcp_cancelled_open", cancelled_open),
    ("mcp_two_apps", two_apps),
];

fn start(folder: &Path) -> Client {
    Client::start(&mut command(folder))
}

/// Opens the test app, and returns the session's name.
fn session(client: &mut Client, app: &Path, args: &[&str]) -> (String, Told) {
    let args = [&["--app"], args].concat();
    let told = client.tool("open", json!({ "app": app, "args": args }));
    assert!(!told.error, "{}", told.text);
    let name = told.text.lines().next().unwrap();
    (name.strip_prefix("session ").unwrap().into(), told)
}

fn wait_until(what: &str, limit: Duration, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < limit, "{what} after {limit:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn is_png(picture: &str) -> bool {
    // The first bytes of every PNG file.
    picture.starts_with("iVBORw0KGgo")
}

/// Open, use, find a mistake, look closer, close.
fn whole_loop(folder: &Path) {
    fs::create_dir(folder.join(".git")).unwrap();
    let mut client = start(folder);
    let (name, opened) = session(&mut client, &app(folder, "loop"), &["probed", "stay"]);
    assert_eq!(name, format!("loop-{}", std::process::id()));
    let lines: Vec<_> = opened.text.lines().collect();
    assert_eq!(lines[1], "window \"Test app\" 320x200");
    assert_eq!(lines[2], "switch button \"Switch <b>on</b>\"");
    assert!(lines[3].starts_with("picture ") && opened.pictures.is_empty());

    let kept = client.tool("keep", json!({ "session": name, "name": "off" }));
    assert!(
        !kept.error && kept.text.contains("off.png"),
        "{}",
        kept.text
    );
    assert!(folder.join("winstage-kept").join("off.png").is_file());

    let steps = ["same:off", "click:switch", "text:Switch"];
    let done = client.tool("do", json!({ "session": name, "steps": steps }));
    assert!(!done.error, "{}", done.text);
    assert!(done.text.contains("~ switch button"), "{}", done.text);
    assert!(done.pictures.is_empty());

    // A check that is not true. The tool itself did not fail.
    let steps = ["text:Nowhere"];
    let wrong = client.tool("do", json!({ "session": name, "steps": steps }));
    assert!(!wrong.error);
    assert!(
        wrong.text.starts_with("problem: text:Nowhere failed"),
        "{}",
        wrong.text
    );
    // One that only a picture can explain brings it.
    let differs = client.tool("do", json!({ "session": name, "steps": ["same:off"] }));
    assert!(
        differs.text.starts_with("problem: same:off"),
        "{}",
        differs.text
    );
    assert_eq!(differs.pictures.len(), 1);
    assert!(is_png(&differs.pictures[0]));

    let look = client.tool("look", json!({ "session": name, "picture": true }));
    assert!(look.pictures.len() == 1 && is_png(&look.pictures[0]));
    let one = client.tool("look", json!({ "session": name, "find": "switch" }));
    assert!(one.text.contains("at 20,20 120x40"), "{}", one.text);
    let sizes = client.tool("look", json!({ "session": name, "sizes": "auto" }));
    assert!(sizes.text.contains("looks: "), "{}", sizes.text);
    assert!(!sizes.pictures.is_empty() && is_png(&sizes.pictures[0]));

    let closed = client.tool("close", json!({ "session": name }));
    assert_eq!(closed.text, format!("closed {name}\n"));
    let late = client.tool("look", json!({ "session": name }));
    assert!(
        late.error && late.text.contains("was closed"),
        "{}",
        late.text
    );
    assert_eq!(host_and_app(folder), Vec::<String>::new());

    // An app that its own steps have ended is no error for close.
    let (name, _) = session(&mut client, &app(folder, "loop"), &["probed", "stay"]);
    client.tool("do", json!({ "session": name, "steps": ["key:Quit"] }));
    let ended = client.tool("close", json!({ "session": name }));
    assert!(!ended.error, "{}", ended.text);
    assert!(ended.text.contains("exit code 0"), "{}", ended.text);

    // What a typical task costs an agent to read.
    let read = [&opened, &done, &wrong, &closed].map(|told| told.text.len());
    println!("mcp: open, do, a failed check and close: {read:?} bytes");
}

fn with_a_greeting(folder: &Path) {
    let mut client = start(folder);
    client.modern = false;
    let params = json!({ "protocolVersion": "2025-06-18", "capabilities": {} });
    client.ask("initialize", params);
    client.write(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    let (name, _) = session(&mut client, &app(folder, "greeted"), &["probed", "stay"]);
    // A line that is no request harms neither the session nor the server.
    client.write(b"{ not json");
    assert_eq!(client.read()["error"]["code"], -32700);
    // The app ends, and can still be asked how.
    let steps = json!({ "session": name, "steps": ["key:Quit"] });
    let quit = client.tool("do", steps);
    assert!(quit.text.contains("exit code 0"), "{}", quit.text);
    let steps = json!({ "session": name, "steps": ["exited:0"] });
    let exited = client.tool("do", steps);
    assert_eq!(exited.text, "true: exited:0\n");
}

/// Sessions of the command and of the server are the same ones, but only its
/// own end with the server.
fn shares_sessions(folder: &Path) {
    let by_command = open(folder, &app(folder, "command"), &["probed", "stay"]);
    let by_command = by_command.json["session"].as_str().unwrap();
    let mut client = start(folder);
    let steps = json!({ "session": by_command, "steps": ["click:switch"] });
    let done = client.tool("do", steps);
    assert!(done.text.contains("on:true"), "{}", done.text);

    let (by_server, _) = session(&mut client, &app(folder, "server"), &["probed", "stay"]);
    let done = ask(folder, &["do", "-s", &by_server, "click:switch"]);
    assert_eq!(done.code, 0, "{}", done.json);
    let lost = client.tool("look", json!({ "session": "lost" }));
    assert!(
        lost.error && lost.text.contains("Open now: "),
        "{}",
        lost.text
    );
    assert!(lost.text.contains(&by_server), "{}", lost.text);

    client.input = None;
    wait_until("still open", Duration::from_secs(10), || {
        host_and_app(folder) == [by_command]
    });
    assert_eq!(ask(folder, &["look", "-s", by_command]).code, 0);
    assert_eq!(ask(folder, &["close", "-s", by_command]).code, 0);
}

fn client_that_goes_away(folder: &Path) {
    let mut client = start(folder);
    let (name, _) = session(&mut client, &app(folder, "gone"), &["told", "stay"]);
    let line = first_line(folder, &name);
    // Its end of the pipe closes, whether it ends well or is killed.
    client.input = None;
    wait_until("server runs", Duration::from_secs(5), || {
        // No tool of it is needed any more.
        host_and_app(folder).is_empty()
    });
    assert!(client.server.wait().unwrap().success());
    assert_gone(&line);
}

/// It can do nothing itself then, and the app is in the middle of a step.
fn killed_server(folder: &Path) {
    let mut client = start(folder);
    let (name, _) = session(&mut client, &app(folder, "killed"), &["told", "stay"]);
    let line = first_line(folder, &name);
    let arguments = json!({ "session": name, "steps": ["wait:25000"] });
    client.send(
        "tools/call",
        json!({ "name": "do", "arguments": arguments }),
    );
    std::thread::sleep(Duration::from_millis(500));
    client.server.kill().unwrap();
    client.server.wait().unwrap();
    wait_until("still open", Duration::from_secs(12), || {
        host_and_app(folder).is_empty()
    });
    assert_gone(&line);
}

fn harm(folder: &Path) {
    if !cfg!(debug_assertions) {
        println!("skipped mcp_harm: only a debug build of winstage can pretend a change");
        return;
    }
    let pretend = |finder| Client::start(command(folder).env("WINSTAGE_TEST_HARM", finder));
    let is_stop = |told: &Told| {
        assert!(told.error && told.pictures.is_empty());
        assert!(told.text.starts_with("STOP."), "{}", told.text);
        assert!(
            told.text.contains("foreground lock timeout"),
            "{}",
            told.text
        );
        assert!(told.text.contains("ell the person"), "{}", told.text);
    };
    let args = ["--app", "probed", "stay"];

    // While the app runs. Then the server opens nothing more.
    let mut client = pretend("guard");
    let guarded = app(folder, "guarded");
    is_stop(&client.tool("open", json!({ "app": guarded, "args": args })));
    is_stop(&client.tool("open", json!({ "app": guarded, "args": args })));
    assert_eq!(host_and_app(folder), Vec::<String>::new());

    // A server that was started after that tells it, and goes on.
    std::thread::sleep(Duration::from_millis(1100));
    let mut client = start(folder);
    let name = format!("guarded-{}", std::process::id());
    let old = client.tool("look", json!({ "session": name }));
    assert!(old.error && !old.text.contains("STOP"), "{}", old.text);
    assert!(old.text.contains("foreground lock timeout"), "{}", old.text);
    let (again, _) = session(&mut client, &guarded, &args[1..]);
    assert!(!client.tool("close", json!({ "session": again })).error);

    // At the end. The other session can only be closed.
    let mut client = pretend("end");
    let (first, _) = session(&mut client, &app(folder, "first"), &args[1..]);
    let (second, _) = session(&mut client, &app(folder, "second"), &args[1..]);
    is_stop(&client.tool("close", json!({ "session": first })));
    is_stop(&client.tool("look", json!({ "session": second })));
    let steps = json!({ "session": second, "steps": ["click:switch"] });
    is_stop(&client.tool("do", steps));
    assert_eq!(host_and_app(folder), [second.as_str()]);
    let closed = client.tool("close", json!({ "session": second }));
    is_stop(&closed);
    assert!(closed.text.contains(&format!("closed {second}")));
    assert_eq!(host_and_app(folder), Vec::<String>::new());
}

/// Nobody would know of its session.
fn cancelled_open(folder: &Path) {
    let mut client = start(folder);
    let app = app(folder, "cancelled");
    let arguments = json!({ "app": app, "args": ["--app", "probed", "stay"] });
    let id = client.send(
        "tools/call",
        json!({ "name": "open", "arguments": arguments }),
    );
    wait_until("not open", Duration::from_secs(20), || {
        folder.join("winstage").is_dir()
    });
    let cancel = json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id },
    });
    client.write(cancel.to_string().as_bytes());
    // This waits for the one before, so that is over when its answer comes. It
    // is also the only answer.
    let arguments = json!({ "app": app, "args": ["--app", "plain"] });
    let next = client.tool("open", arguments);
    assert!(next.text.contains("exit code 0"), "{}", next.text);
    assert!(!next.text.contains("replaced"), "{}", next.text);
    client.assert_silent();
    assert_eq!(host_and_app(folder), Vec::<String>::new());
}

/// Each has its own variables, and does not wait for the other.
fn two_apps(folder: &Path) {
    let mut client = start(folder);
    let mut greeting = |name: &str, env| {
        let app = app(folder, name);
        let arguments = json!({ "app": app, "args": ["--app", "echo"], "env": env });
        client.tool("open", arguments);
        let session = format!("{name}-{}", std::process::id());
        let output = folder.join("winstage").join(session).join("app-output.txt");
        let output = fs::read_to_string(output).unwrap();
        let line = output.lines().find(|line| line.starts_with("GREETING "));
        line.unwrap().to_string()
    };
    assert_eq!(
        greeting("with", json!({ "GREETING": "hi" })),
        "GREETING Some(\"hi\")"
    );
    assert_eq!(greeting("without", json!({})), "GREETING None");

    let (slow, _) = session(&mut client, &app(folder, "slow"), &["probed", "stay"]);
    let (quick, _) = session(&mut client, &app(folder, "quick"), &["probed", "stay"]);
    let mut wait = |session: &str, time: &str| {
        let arguments = json!({ "session": session, "steps": [time] });
        client.send(
            "tools/call",
            json!({ "name": "do", "arguments": arguments }),
        )
    };
    let ids = [
        wait(&slow, "wait:4000"),
        wait(&slow, "wait:1"),
        wait(&quick, "wait:1"),
    ];
    let order = [(); 3].map(|()| client.read()["id"].as_u64().unwrap());
    assert_eq!(order, [ids[2], ids[0], ids[1]]);
}
