//! The `winstage` command. Nothing here is part of the library an app embeds.

#[cfg(windows)]
mod checks;
#[cfg(windows)]
mod cli;
#[cfg(windows)]
mod report;
#[cfg(windows)]
mod session;
// The tests of the way from outside use more of these than the command.
#[cfg(windows)]
#[allow(dead_code)]
mod outside;
#[cfg(windows)]
#[allow(dead_code)]
mod way;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    cli::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("winstage: runs only on Windows");
    std::process::exit(2);
}
