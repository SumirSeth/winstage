# Adding winstage to an app

You do not have to: `winstage open` can use most apps from outside. Add the library to find flickers, and to use controls that your app draws itself and Windows does not know.

This is for a Windows app that draws its own interface. Expect about an hour, most of it for the driver. [minimal.rs](../examples/minimal.rs) is a whole app with it. Two other people's Direct2D apps needed 90 and 103 added lines.

You add four things: a feature, a hook where you draw, a driver that knows your controls, and one call that starts it.

## 1. The feature

```toml
[features]
winstage = ["dep:winstage"]

[dependencies]
winstage = { path = "../winstage", optional = true }

[profile.dev.package.winstage]
opt-level = 3
```

The last two lines go into the `Cargo.toml` of the workspace. Without them, a debug build needs about 160 ms to record a 1080p frame, and with them 7 ms. Frames that come faster than that are dropped, and a flicker in them is missed.

Put your side into one module, `#[cfg(feature = "winstage")] mod probe;`, and the same `cfg` on each line that calls it. A build without the feature then has nothing of winstage in it. To check, `cargo tree -e normal` must not list it.

## 2. The hook

Create the probe on the UI thread when the app starts. It is `None` unless the winstage command started the app. Create it before you start other processes, which should not take part. Keep it next to your state, not inside the part that a step borrows. A `thread_local!` is often the easiest place.

```rust
if let Some(probe) = Probe::from_env()? { /* keep it */ }
```

Then call one hook for every frame, where you draw:

| You draw with | Call | Where |
| --- | --- | --- |
| Direct2D | `probe.d2d(target.as_raw(), hwnd.0)` | after all drawing, just before `EndDraw`, with no layer open |
| D3D11 swap chain | `probe.swap_chain(chain.as_raw(), hwnd.0, dpi, alpha)` | after drawing, just before `Present` |
| anything else | `probe.frame(frame, Placement::of(hwnd.0)?)` | when the pixels are ready, before they are shown |

A Direct2D target must be created with `D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE`. Set it only when the feature is on.

The hooks do nothing until a picture or a recording needs the frame. Before a `frame` that is slow to read back, ask `probe.wants_frame()`.

**Any version of the `windows` crate works**, because the hooks take plain pointers. `as_raw` comes from `windows::core::Interface`. Where `HWND` holds a number instead of a pointer, write `hwnd.0 as _`.

## 3. The driver

```rust
struct MainWindow(HWND);

impl Driver for MainWindow {
    /// Everything that can be pressed, in pixels of the client area.
    fn controls(&self) -> Vec<Control> { … }

    fn perform(&self, action: &Action) -> winstage::Result<()> {
        winstage::send(self.0.0, action, &self.controls())
    }

    /// Ask for a new frame.
    fn paint(&self) { /* InvalidateRect(self.0) */ }
}
```

The driver is not the app itself but a small type that can reach it, usually through the window's handle.

`Control::new("save", "button", "Save", bounds).state(json!({ "enabled": true }))` makes a control. Its ID must stay the same between runs, and its state is what a test wants to know. `json` comes from winstage. If the app keeps a list of areas for its own hit test, make `controls` from that. A control in another window than the main one needs that window's handle in its state as `window`, and its place in that window. Without it, winstage takes it for a part of the main window.

`send` posts the window messages that real input causes. A click may open a menu or a dialog: the next steps go on while it is open, and typing goes to the dialog. `set` needs to know the text that is there, from `value` in the state of the control: `.state(json!({ "value": text }))`. A window whose class has no `CS_DBLCLKS` gets a double-click as two clicks. Handle `Action::Focus` yourself, before `send`: how a control gets the focus without a click is up to the app.

### Light and dark

If your app has two looks, let the driver choose one. `winstage looks` then shows both.

```rust
fn perform(&self, action: &Action) -> winstage::Result<()> {
    match action {
        Action::Theme { dark } => { /* draw with that theme from now on */ Ok(()) }
        _ => winstage::send(self.0.0, action, &self.controls()),
    }
}
```

Change only what your app draws, not the setting of Windows. `send` returns an error for this action, and `looks` leaves light and dark out with a note.

## 4. The start and the end

Once the window exists, on the UI thread:

```rust
probe.start(driver)?;
```

It returns at once. The commands then do their steps from your own message loop, which needs no change. The way in is the same for `winstage open` and `winstage run`, and is used by itself.

After the loop, call `probe.finish()`. If the app is closed while it is recorded, that writes the last frames. Dropping the probe does that too, but a `thread_local!` is dropped only after Windows has ended the thread that writes.

## When a step does nothing

`winstage do` says `nothing changed`, and `winstage run` puts a `note` on the step. The usual causes:

- **The app asks Windows about input.** `GetCursorPos`, `GetKeyState` and raw input report the real mouse and keyboard. A step only sends messages. There are no key combinations for the same reason.
- **The control is a window of its own**, such as a native button. `click` goes to the window you gave to `send`. Send the messages to the child instead. Typing does reach a native text box that has the focus.
- **`mouse-down` is still down.** It has no release. `click` has.

## egui, winit and others that own the loop

Nothing changes for them. `start` needs only that someone runs a message loop on that thread.

[The egui example](../examples/egui/src/probe.rs) is complete, for eframe with **glow**. It reads each frame in a paint callback on the top layer, so recordings and flicker checks work.

With **wgpu**, which is eframe's default, you get **pictures only**. Its screenshots arrive later and on another thread, and asking for one in every frame makes the app draw without end. That is no base for a flicker check. This is from reading its source; the example does not cover it.

## What the picture leaves out

You get what the app drew into its own target. Not in it: the window frame, blur and shadows from Windows, DWM thumbnails, and child windows such as a native text box. Other windows of the app that are open are added from outside, at their places.

## What a test run shares with the real session

The window is out of sight, but the app runs as you. Files, registry, single-instance checks, global hotkeys, sound, tray icons and anything opened through the shell are the real ones. Switch them off in the test build, or point them elsewhere. [The list](command.md#what-a-hidden-desktop-does-not-separate) has the details.
