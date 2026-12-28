//! Runs the real command against a small app. This executable is both the test
//! and the app, and the app only ever starts on a hidden desktop.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
#[path = "support/cli_app.rs"]
mod app;
#[cfg(windows)]
#[path = "support/cli_tests.rs"]
mod cases;
#[cfg(windows)]
#[path = "support/mcp_client.rs"]
mod client;
#[cfg(windows)]
#[path = "support/mcp_tests.rs"]
mod mcp;
#[cfg(windows)]
#[path = "support/session_tests.rs"]
mod sessions;

#[cfg(windows)]
fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--app") {
        app::main(&args.next().expect("a kind of app"), args.collect());
        return;
    }
    cases::main();
}
