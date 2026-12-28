---
name: winstage
description: Open a Windows desktop app on a hidden desktop, use it, check it and see it, without disturbing the person at the PC. Use after you change the window, controls, layout or behaviour of a Windows app, or to reproduce a bug in one.
---

# Try a Windows app with winstage

Use the winstage tools `open`, `do`, `look`, `keep` and `close`, or the commands of the same names. `winstage --help` lists all steps and checks.

```
winstage open C:\path\app.exe
winstage do "set:name=Ada Lovelace" click:save text:Saved
winstage close
```

## The loop

1. Build the app.
2. `open` it with the full path of the .exe. Note the session name and the control IDs.
3. `do` some steps and end with a check of what must be true now: `["set:name=Ada", "click:Save", "text:Saved"]`. The steps wait for the app by themselves, so leave out `wait:`.
4. Read what changed. `+` is new, `~` changed, `-` gone. After each change, also check what depends on it: counts, totals, the status bar, buttons that must be enabled or not.
5. If the layout matters, look at a picture. The tools send it with `picture: true`, and the commands print its path. For several window sizes in one picture: `look` with `sizes: "auto"`, or `winstage looks`.
6. `close`. Fix the code, build, and begin again.

- **`do` compares only its end with its start.** A row that was added and then lost in the same `do` is not mentioned. End the `do`, or put a check, where you want to see the state.
- **`set:ID=TEXT` replaces the text**, and `set:ID=` empties it. `type:TEXT` adds at the text cursor.
- **A menu** takes a click for each level, in one `do`: `click:contact click:new`.
- **A dialog** blocks the window behind it. Use or close the dialog first. Checks can still read the window behind.
- **Pictures** show all open windows of the app. `picture:NAME` among the steps is saved as `NAME.png` in `%TEMP%\winstage\SESSION`, and the answer gives the path. `keep` and `same:` are about the main window alone.
- **Hints** name cut-off text, overlaps and weak contrast. `open` and `look` give them all, `do` only new ones. They can be wrong: look at the picture.

## When a check fails

The answer begins with `problem:` and says what is there instead. The steps after it were not done.

- Wrong ID or text: use one from the list, or `look`. IDs and names must match in full, `New...` with its dots.
- It needs more time, for example for a server: `wait-for:text:Saved` waits up to 20 seconds.
- `same:NAME` failed: look at the picture that comes with it. If the new look is right, `keep` it again.
- A row of a list did not open: `double-click:ID`.
- Otherwise the app is wrong. Fix the app, not the check.

## Limits

- Browsers, Electron apps and Store apps are refused. Don't look for a way around that.
- Files, the registry and sound are the real ones. Don't click what deletes or sends something real.
- The clipboard is closed to the app, so copy and paste do nothing.

Exit codes: 0 fine, 1 a problem in the app or a failed check, 2 winstage could not do it, 3 stop.

## STOP, or exit code 3

Something on the person's own desktop changed, or winstage could not watch it. Make no more winstage calls and don't open the app in another way. Tell the person what the answer says, and wait for them.
