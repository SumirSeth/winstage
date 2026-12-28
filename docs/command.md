# The winstage command

`winstage --help` is enough to use it, and `winstage COMMAND --help` has the options. This page adds what does not fit there.

## Which way in

winstage uses most apps from outside. It refuses browsers, apps built on one such as Electron, and packaged apps, and says why. An app that [has the library in it](adopting.md) is used from inside instead, without an option. That is faster, sees controls that the app draws itself, and is the only way to record frames and find flickers.

The app gets the folder you are in as its working folder, and your environment. APP can be a path, with or without `.exe`, or a name found in `PATH`. Scripts are refused, so arguments always arrive as you wrote them.

## Sessions

`winstage open` starts a small process without a window, the host. It keeps the app and its hidden desktop, and the other commands talk to it. The host itself runs on a second hidden desktop, so that threads which Windows starts in it are not on yours. If no hidden desktop can be made, nothing is started. Only you can: its pipe is closed to other users.

- **Its name** is the app's file name, or what you give with `-s`. A name that another app has is refused.
- **Which one a command uses**: the only one opened from this folder, or from one above or below it. If there are several, the command lists them and does nothing.
- **Several commands at once** wait for each other. Steps of two commands never mix. If a command is ended while it waits, its steps are not done.
- **The same app again**: `open` ends the session that runs the same file and starts a new one. It says `replaced`.

A session ends

- with `winstage close`,
- when the app exits,
- after 10 minutes without a command, or what `--idle` says,
- when its host is killed,
- when `winstage mcp` ends, if that opened it. [agents.md](agents.md) says more.

The app and everything it started end with it, at once and without a question about unsaved work. The next command says what happened, and how to open the app again.

**A build that cannot write the .exe** means that a session still runs it. `winstage close` returns once the file is free.

**If your tool ends every process after each command**, a session cannot stay. The next command says that the host was ended from outside. Use `winstage run` then.

**`close` waits** until the app and the host are gone and your desktop was looked at once more. If the app hangs, that takes about a second longer.

**If the app has already ended by itself**, for example after a click on its Cancel button, `close` says so. With exit code 0 that is a normal end, and `close` gives 0 too. Any other exit code, as after a crash, is a problem of the app as it is for `do`: `close` tells it with the last lines the app printed, and gives 1. A session that was closed before, or never was, gives 2.

The files are in `%TEMP%\winstage\NAME`: pictures, `app-output.txt` with what the app printed, and `session.json`. They stay for a day after the session.

## Answers

Text is made for reading, and is short:

```
> winstage open target\debug\app.exe
session app
window "Notes" 640x480
search textbox "Search"
save button "Save" enabled:false
picture C:\...\Temp\winstage\app\1.png

> winstage do set:search=milk
~ search textbox "Search" value:"milk"
~ save button "Save", was enabled:false
picture C:\...\Temp\winstage\app\2.png (changed: 16,12 420x32)
```

`do` says only what differs from what the last command showed: `+` for a new control, `~` for a changed one, `-` for one that is gone. It compares the end with the start: a line that one step added and another removed is not told. End the `do` where you want to see the state, or put a check there. The picture is named only if what is drawn has changed. `nothing changed` means that both are the same. A text cursor that blinks does not count, so a key that only moves it may give that answer too. If the picture cannot be trusted, the answer is only `nothing changed in the list of controls`.

A picture shows all open windows of the app at the places they have, so a dialog or a menu is in front of the main window as a person would see it. With more than one window, the answer says `shows:` with their names, and `not in it:` for one that could not be captured, with the reason. Kept pictures, `same:`, `looks` and hints that measure pixels are about the main window alone.

A picture that shows nothing, or that did not follow the app, is not given out as a good one. A note says so.

`--json` gives the same answer as one JSON document. Fields that have nothing to say are left out.

| Field | Meaning |
| --- | --- |
| `ok` | true when there are no `problems` and no `user_desktop` |
| `problems` | sentences that say what is wrong and what to do next |
| `session` | its name |
| `windows` | after `open` and `look`, and after `do` if they changed. One that takes no input has `enabled: false`, and `blocked_by` with the title of the dialog in front of it |
| `controls`, `control` | all of them, or the one you asked for |
| `added`, `changed`, `removed`, `moved` | what `do` caused. `removed` has ID, role and name. `moved` has the IDs of controls with another place or size |
| `nothing_changed` | true if neither the controls nor the picture changed |
| `controls_unchanged` | true if the controls did not change, but the picture cannot be trusted |
| `picture`, `changed_area` | the file, and the part of it that is new |
| `picture_shows`, `not_in_picture` | with more than one window: the titles of those in the picture, and `window` and `why` of those that are not |
| `same_picture` | nothing was drawn since that picture |
| `pictures` | one for each `picture:NAME` step: `name`, which needs a letter, `picture` with its file, and `after_step`, how many steps and checks came before it. `shows` and `lacks` name windows as `picture_shows` and `not_in_picture` do. `picture` beside it shows the end. From `looks`, only `picture` |
| `not_run` | the steps after the one that failed. As text they have quotes where a shell needs them |
| `checks` | each check with `ok`, and if it failed `problem`. For `same:NAME` also `picture`, which shows the difference |
| `hints`, `more_hints` | what looks wrong, and how many more there are |
| `kept` | the file that `keep` wrote |
| `looks` | the sizes and themes in the picture of `looks`, in order |
| `closed`, `ended` | from `close`: the sessions it ended, and those whose app had ended before, with `exit_code` |
| `user_desktop` | something reached your own desktop. See below |
| `notes` | what to know about the answer, such as a list that was cut |
| `exit_code`, `app_output_end` | if the app has ended |

The exit code is 0 when all is well, 1 for a problem in the app, such as a crash or a step that failed, 2 when the command could not be run, and 3 when something reached your own desktop.

### When something reached your desktop

winstage ends the app when one of its windows opens on your desktop, when one of your windows starts or stops being always on top (a window you open meanwhile counts once it has looked the same for a second, and what changes within that second is not noticed), or when the time changes for which Windows holds new windows back. That is a result of its own, not a problem of the app and not a failed check:

```
YOUR DESKTOP: Something on your desktop changed while the app ran, noticed after step 2 (click:save): ...
Stop here and tell the person at this PC before winstage is used again.
```

In JSON it is `user_desktop`, without `problems`. Any command can give it, `close` too, because winstage looks once more after the app has ended. If it was found when no command was waiting, the next one tells it.

It says what was seen, not who did it. You or another program may have made the change. winstage changes nothing back.

## IDs

A step or a check names a control by its ID from the list, with the same capitals, or by its name in any capitals. Either must match in full: `click:New` does not find `New...`, but the answer suggests it.

`#email` at the end of a line is the automation ID, the name that the app's code gives the control. winstage makes its ID from that, or else from the name. If a field, its label and a column would all get `email`, the field has it, and the others are `email-text` and `email-column`. Only controls of the same role are numbered: `email-2`. A control keeps its ID for as long as it is there.

## Windows behind a dialog

While a dialog blocks a window, a person can do nothing in that window. So a step for a control in it fails, and names the dialog. So does `resize`. Checks and `look` still read it. winstage goes by what Windows says about the window, not by titles. A dialog that an app draws inside its own window, as WinUI does, blocks nothing for Windows and is not noticed.

For an app with the library, this holds for the steps that name a control. A control outside of the main window must have the handle of its window as `window` in its state.

## Apps that are slow or hang

A busy app is waited for: 19 seconds for the list of controls, and 25 for a step. If its window takes no messages at all for 5 seconds, it hangs, and the answer says so without waiting longer. An app with the library has 10 seconds for each answer.

## Incomplete lists

A list is cut when the app is too slow to answer, or so large that it cannot be read in five seconds. A note says so. `do` then names no control as gone, since it may only be unread, and does not say `nothing changed`. A check that needs the missing part, such as `no-text`, fails with `could not tell`. So does one about an app that tells Windows nothing about its controls.

An answer names at most 300 controls of a kind, and in `more_controls`, `more_added`, `more_changed`, `more_moved` or `more_removed` how many are left out. `look --all` names all. It shows at most 200 letters of a name and 2000 of a value. That is no cut list: checks see all that was read.

## Text

`set:ID=TEXT` replaces what is in a text box, and `set:ID=` empties it. It needs no click or focus before it. `type:TEXT` adds at the text cursor of the control that was clicked or focused last, as a keyboard does.

After Tab, Shift+Tab, Enter, Escape, an arrow, a function key or a shortcut, the focus may be elsewhere. Then `type:` and `key:` ask where it is, so `click:name type:Ada key:Tab type:Lovelace` fills in two fields. Ctrl+A, C, V, X, Y and Z stay in the field. If no control says that it has the focus, `type:` fails and types nothing. So it does if the Tab has not left the field and there are others: an app may take no Tab from outside. Use `click:` or `focus:` then.

Some apps hide a dialog instead of closing it, and it would go on taking the menus and the shortcuts. Before the next step, the window behind it is made the active one of the app. If that does not work, a shortcut fails and says that no window took it.

Escape closes a menu, but the menu bar keeps the keyboard until the next Escape. A shortcut ends that first, and closes a menu that is still open.

A WPF app does not see Ctrl, Shift or Alt while it is out of sight. A key with one of them fails there, since the app would take it as the key alone. Tab works.

A native text box gets `set` as a click, a selection of all and the letters. Other apps get the text as a whole through UI Automation, without a message for each letter. If the app makes something else of the text, a note says what.

## Clicks

`click` and `double-click` go to the middle of a control. In a list with columns they go to the icon or the first letters of the row, since the rest of a row often takes no click. A double-click is sent as mouse messages, also where a click goes through UI Automation. Some apps that draw their own controls ignore those.

Each step takes its control as it is at that moment, also if the step before has moved or enabled it. An ID of a row belongs to the row's name: if the rows move up, the ID goes with it.

An entry of a menu that the app draws is clicked again in another way only if nothing at all came of the first click. If that cannot be seen, the step fails and says so.

## Checks

A check is a word for `expect`, or stands among the steps of `do`, `run` and `looks`.

| Check | True when |
| --- | --- |
| `text:TEXT`, `no-text:TEXT` | a name, a value or a window title contains it, or none does. Capitals count |
| `control:ID` | there is one with this ID, or it is the only one with this name |
| `enabled:ID`, `disabled:ID`, `checked:ID`, `unchecked:ID` | it is in that state. `checked` and `unchecked` are for checkboxes, radio buttons and toggles |
| `selected:ID` | this row, tab or radio button is chosen. If not, the answer names what is |
| `focused:ID` | the keys go to it. If not, the answer names what has them |
| `value:ID=TEXT` | its value, or its name if it has none, is exactly this |
| `window:TITLE` | a window's title contains it |
| `same:NAME` | the main window looks like the kept picture |
| `no-hints` | `look` would give no hint. Needs a whole picture |
| `running`, `exited:CODE` | the app is open, or has ended with this code. `expect exited:0` also works after the app has ended |

Checks in a row are asked about the same moment, and all that fail are told. Then nothing after them is done.

A check that is not true yet has 2 seconds. The app has come to rest before it is asked, so this is for what comes later: a file being saved, an answer from a server. A longer wait would make every wrong check slow. `wait-for:CHECK` has 20 seconds, for work that is known to take long. `no-text` is true at once if the text is not there yet, so wait for the end of the work first.

## Kept pictures

`winstage keep NAME` writes `winstage-kept\NAME.png` at the top of the git repository, or in the folder of the session if there is none. It is an ordinary picture: look at it, and put it under version control. A picture that is blank, stale or not whole is refused, and `same:NAME` fails with the reason. One that was there before is replaced, and a note says if it was different.

`same:NAME` lets pass what nobody sees: two levels of colour, a text cursor in a text box, and grey instead of coloured edges on letters of the same shape. A dot, a line that moved by one pixel or a changed letter fails. The answer names the places, and a picture shows kept, now and the difference.

When the size, the scale, the theme or the kind of text smoothing is another one, it says that and not a mass of pixels. So a picture kept on one PC may not fit another.

## Many looks

`winstage looks` shows the window at two thirds of its size, at its size and at one and a half times it, side by side, with the hints of all. A side of the picture has up to 1500 pixels, since models shrink larger ones. If the windows would get too small to read, there are more pictures. `--sizes` takes others. Steps are done again before each look.

- **Fixed size**: a dialog that cannot be resized gets one look.
- **Light and dark** need the library and a driver that handles [`Action::Theme`](adopting.md#light-and-dark). For other apps Windows can only change them all at once, and winstage leaves your settings alone.
- **Display scale** is left out. Windows sets it by monitor, and an app cannot be given another one from outside.

## Hints

A hint is measured in the list of controls and in the picture. The most serious come first, and four at most. `do` gives only new ones.

- **Outside**: a control that can be used lies outside of the window, or its edge cuts it. If it is in something that scrolls, that is no hint: the control has `scroll_for_rest` instead.
- **Overlap**: two controls share a part, and neither is in the other. For text only what is drawn counts.
- **Text cut off**: it needs clearly more room than it has. What is drawn must look like the name, since a button may show an icon and have its name for screen readers only. In fonts that are far from those of Windows, such as Consolas, cut text is mostly not found.
- **Contrast**: below 2.5 to 1 between the text and what is behind it.
- **No size, no name.**

Nothing is measured in a picture that is not whole. Lists, trees, documents and images are left out, since scrolling cuts them on purpose. The rules have been tried on `charmap` and on drawn samples only. `charmap` gave two wrong hints, and none after a change of the rules. How often they are wrong for other apps is not known.

## Run

`winstage run` opens the app, does the steps, ends it and saves a report. It is no session that other commands can use, but works like one: a host process on a hidden desktop has the app. The host ends the app after the last step or a failed one, after Ctrl+C, and when the command itself is ended. `--timeout` limits all of it together.

| File | Holds |
| --- | --- |
| `result.json` | the answer in JSON |
| `report.html` | the same for people, in one file |
| `pictures\NAME.png` | what the app showed at each `picture` step |
| `flickers\1-frame-18.png` | each flicker before, during and after, for up to 20 |
| `recording.wsr` | every frame, with `--record` or `--flicker` |
| `app-output.txt` | the app's stdout and stderr, in order |

Checks count as steps in all of these. Hints are given only with `no-hints`.

winstage never overwrites or deletes files it did not write. `--out` takes only a new or empty folder.

Its JSON has the fields above that apply, and these:

| Field | Meaning |
| --- | --- |
| `steps` | each step that ran, with what it changed. `note` says that a step changed nothing, or closed the app |
| `frames`, `dropped`, `complete` | how many frames the recording holds, how many are missing, and whether it was closed |
| `checked` | how much there was to go by. `pairs` of neighbouring frames were compared. `judged` frames were short enough to be a flicker, `slow` ones stayed longer than `--max-ms`. Missing frames left `gaps`, and a window that went far from where it was left `jumps`: nothing is compared across either |
| `flicker_count`, `flickers` | what was found, up to 50. Bounds are pixels on screen |

An empty list of flickers means that there were none in what was compared. So these are problems, too:

- **Nothing could be judged**, because the app drew too few frames or every frame stayed longer than `--max-ms`. The exit code is 2.
- **Frames are missing.** They were dropped, or could not be captured. The rest was compared. The exit code is 1. [Step 1 of adopting.md](adopting.md#1-the-feature) makes a debug build fast enough.

A `note` that a step changed nothing is not a problem and does not change the exit code. If it is not what you expect, [the traps](adopting.md#when-a-step-does-nothing) are the usual causes.

## What a hidden desktop does not separate

Windows and input are separate, and the clipboard is closed to the app: copy and paste do nothing. The rest is shared. The app runs as you, at the same time as any copy you have open.

- **Files, profile and registry** are the real ones. A test build that saves settings changes yours. Give it another place, for example with `--env APP_CONFIG=...` if it reads such a variable.
- **Single instance**: an app that allows one copy finds yours. It may exit at once, or hand its command line to it. Turn that check off in a test build, or use another mutex name.
- **Global hotkeys, sound, tray icons and notifications** belong to the whole Windows session. Leave them out of a test build.
- **Things opened through the shell**, such as a web page or a folder, open on your real desktop.
- **Console programs** that a windowed app starts get a console of their own. If Windows Terminal is your default terminal, it may take that console over. Start them with `CREATE_NO_WINDOW`.

If the app itself opens a window on your real desktop, winstage ends it and says so. The window can be seen for a moment before that.

An app that asks for administrator rights cannot be started. Give the test build a manifest that does not ask.

## The report

![A report with a failed step and a flicker](report-light.png)

It follows the system setting for [dark mode](report-dark.png). The fault in this sample was put into `examples/panel.rs` on purpose.
