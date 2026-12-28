<div align="center">

<img src="assets/icon.svg" width="128" height="128" alt="">

# winstage

**Test Windows apps without showing them on your screen.**<br>
For coding agents, scripts and CI.

[![CI](https://github.com/SumirSeth/winstage/actions/workflows/ci.yml/badge.svg)](https://github.com/SumirSeth/winstage/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/SumirSeth/winstage?color=ffd27a)](https://github.com/SumirSeth/winstage/releases/latest)
![Windows](https://img.shields.io/badge/Windows-only-3a2f78)
![Written in Rust](https://img.shields.io/badge/written_in-Rust-cf2f50)
[![MIT licence](https://img.shields.io/badge/licence-MIT-1fa971)](LICENSE)

[Install](#install) · [Test an app](#test-an-app) · [Coding agents](#use-it-with-a-coding-agent) · [Which apps work](#which-apps-work) · [Find flickers](#find-flickers) · [Command guide](docs/command.md) · [Library guide](docs/adopting.md)

<img src="assets/demo.gif" width="900" alt="winstage opens a small app, types into it, changes its theme and checks its text. The app's picture is beside the commands.">

<sub>The output and pictures are from a real run of <a href="examples/panel.rs">a sample app that includes the winstage library</a>. File paths are shortened.</sub>

</div>

winstage runs the app on a hidden desktop. It lists the controls as text, does the steps you name, says what changed and saves pictures. Most apps need no change.

- **Few steps:** open the app, use it and look at the result. The app stays open between commands.
- **Short answers:** after each step, winstage prints only what changed.
- **Clear failures:** a failed check says what the app shows instead.
- **Honest pictures:** if a picture is blank or old, winstage says so.

> **0.1.0 is the first version, so expect problems.** After runs of an early version on one PC, two of the user's own windows stayed on top of all others. We do not know whether winstage caused this. We ran the same version again on GitHub's machines, and it changed no other window. winstage now [watches your desktop](#what-can-reach-your-desktop) and ends the app if this happens.

## Install

Download the zip from [the latest release](https://github.com/SumirSeth/winstage/releases/latest), extract `winstage.exe` and put it in a folder in your `PATH`. The file is not signed, so Windows can show a warning.

Or build it with [Rust](https://rustup.rs):

```powershell
cargo install --git https://github.com/SumirSeth/winstage --tag v0.1.0
```

## Test an app

```powershell
winstage open target\debug\app.exe
winstage do "set:name=Ada Lovelace" click:save text:Saved
winstage look
winstage close
```

1. `open` starts the app, lists its controls and saves a picture. The picture shows all open windows of the app, with dialogs and menus in place.
2. `do` does steps and checks in order, then says what changed since the last command. `text:Saved` is a check: it fails unless the app shows that text.
3. `look` lists the controls and saves a picture again.
4. `close` ends the app and everything the app started. Close the app before you build it again.

A failed check says what the app shows instead:

```text
problem: text:Saved failed: not there. Nearest: status text "Save failed" (waited 2 s)
```

`winstage --help` lists all steps and checks on one screen.

## Use it with a coding agent

`winstage mcp` is an MCP server. It gives an agent five tools: `open`, `do`, `look`, `keep` and `close`. For Claude Code:

```powershell
claude mcp add --scope user winstage -- winstage mcp
```

[The agent guide](docs/agents.md) has the setup for Codex and other programs. It also has [a skill](skills/winstage/SKILL.md), a one-page guide that you can give to an agent.

We did two trials, each with an agent that did not know winstage. The agent got only the skill and a short description of a small app. We had put three mistakes into one app and four into the other. The agents found all seven. The second agent also found a mistake that we had made by accident.

## More commands

| Command | What it does |
| --- | --- |
| `winstage expect CHECK...` | Does checks only. |
| `winstage keep main` | Keeps a picture in your project. The check `same:main` then compares the main window with it. |
| `winstage looks` | Shows the window at several sizes in one picture. |
| `winstage run STEP... -- APP` | Opens the app, does the steps, closes the app and writes a report. Use it in scripts and CI. |

`open` and `look` also give hints about cut-off text, overlapping controls and weak contrast. A hint can be wrong. Hints fail a test only if you use the check `no-hints`.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | No problem found. |
| 1 | The app has a problem, or a check failed. |
| 2 | winstage could not do its work. |
| 3 | Something changed on your own desktop, or winstage could not watch it. Stop and read the message. |

Add `--json` to get the answer as JSON. [The command guide](docs/command.md) describes every field.

## Which apps work

| App | Controls and steps | Pictures | Tried with |
| --- | --- | --- | --- |
| Win32 | Yes | Yes | Notepad, 7-Zip, Notepad++ |
| WinForms | Yes | Yes | KeePass |
| WPF | Yes, but menus may not open | Only with software rendering | ILSpy 9 |
| Avalonia | Yes, but one command can take 16 seconds while the app loads | Yes | ILSpy 11, UniGetUI |
| Qt 6 | Only if Qt was built with accessibility | Yes | NotepadNext, CMake |
| Java Swing | No | Yes | JD-GUI |
| Direct2D or D3D11 | Native controls only | D3D11 yes, Direct2D only with the library | Sample apps |
| Browsers, Electron and other Chromium apps | No | No | |
| Packaged apps, such as Store apps | No | No | |

We tried one version of each app on GitHub's machines. Other apps of the same kind can behave differently. If winstage cannot read an app's controls or picture, it says so. For example, the text in Notepad++ is missing from the picture.

winstage refuses to start the apps in the last two rows.

## Find flickers

An app that draws its own interface can include the winstage library in a test build. winstage then gets exact pictures and knows the controls that the app draws. It can also find a fault that lasts one or two frames:

```powershell
winstage run --flicker click:open wait:500 -- target\debug\app.exe
```

![A list row before, during and after a flicker. It turns white for one frame.](docs/flicker.png)

The library works with Direct2D, D3D11 swap chains and egui with glow. Two Direct2D apps needed 90 and 103 added lines. A build without the feature contains no winstage code. Start with [minimal.rs](examples/minimal.rs), then read [Adding winstage to an app](docs/adopting.md).

The flicker check gives some false alarms, for example on small text that slides. It misses faults in fast motion and faults that Windows causes.

## What can reach your desktop

The app has its own hidden desktop for windows and input. It still runs as you, in your Windows session.

- **Watched:** winstage checks which of your windows stay on top, and how long Windows holds new windows back. It also checks that the app opens no window on your desktop. If one of these changes, winstage ends the app and exits with code 3. A window that you open during a session is watched after one second. It does not undo the change, because you or another program may have made it.
- **Not watched:** everything else, such as which window has the focus.
- **Shared:** files, the registry, sound and global hotkeys. A test build must not change your real settings. [See the full list](docs/command.md#what-a-hidden-desktop-does-not-separate).

If winstage cannot read your desktop, it does not start the app.

## Limits

- winstage cannot change the display scale for one app.
- winstage can switch between light and dark only in an app that has the library.
- winstage refuses a step in a window that a dialog blocks. It cannot tell this for a dialog that the app draws inside its own window. In an app that has the library, it does not refuse `type`, `key` and `scroll`.
- An app that asks Windows for the mouse position or pressed keys gets your real ones.

## Build and test

```powershell
cargo build --release
cargo test
```

`cargo test` opens small test apps on hidden desktops. CI runs the same tests on GitHub's machines.

## Licence

[MIT](LICENSE)
