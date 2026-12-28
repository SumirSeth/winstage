# Changelog

## 0.1.0 - 2026-12-29

First version.

- `open`, `look`, `do` and `close` keep an app open on a hidden desktop between commands.
- `winstage mcp` gives coding agents the tools `open`, `do`, `look`, `keep` and `close`. A skill says when to use them.
- `run` opens an app, does steps and checks, closes the app and writes a report.
- `expect` checks text, controls, windows, exit codes and kept pictures.
- Pictures show all open windows of the app and name them. `keep`, `same:` and `looks` use the main window only.
- Steps refuse a window that a dialog blocks, and name the dialog.
- winstage waits for a busy app, and reports an app that hangs.
- `looks` shows the window at several sizes in one picture.
- Hints point out cut-off text, overlapping controls and weak contrast.
- The library gives exact pictures and finds flickers in apps that draw their own interface.
- winstage watches the user's desktop. It ends the app and exits with code 3 if a watched setting or window changes.
