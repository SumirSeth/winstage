//! Real apps of several kinds, each on a desktop that is never shown.
//!
//! The native app is this test program itself, started again with the name
//! of the kind in `WINSTAGE_TEST_APP`. The .NET apps are built with the
//! compiler that Windows ships, and skipped where it is missing.

use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    time::{Duration, Instant},
};

use winstage::{Action, Control};

use super::{Outside, Start};
use crate::way::{Trust, Way};

mod native;

const KIND: &str = "WINSTAGE_TEST_APP";

/// Not a test: the app that the tests start. Does nothing when run as one.
#[test]
#[ignore = "the app under test"]
fn app() {
    let Ok(kind) = std::env::var(KIND) else {
        return;
    };
    // No window may ever open where a person could see it.
    winstage::hidden_desktop::require_probe_desktop().expect("only on a winstage desktop");
    native::run(&kind);
}

fn open_native(kind: &str) -> Outside {
    let exe = std::env::current_exe().unwrap();
    let args: Vec<OsString> = ["outside::tests::app", "--exact", "--ignored", "--nocapture"]
        .map(OsString::from)
        .into();
    let env = [(OsStr::new(KIND), Some(OsStr::new(kind)))];
    let start = Start {
        env: &env,
        ..Default::default()
    };
    let mut way = Outside::open(&exe, &args, &start).unwrap();
    assert!(way.settle(Duration::from_secs(10)).unwrap(), "never ready");
    way
}

/// A .NET test app, built once. `None` where Windows has no compiler for it.
fn dotnet(kind: &str) -> Option<PathBuf> {
    static BUILD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one_at_a_time = BUILD.lock().unwrap_or_else(|error| error.into_inner());
    let framework = PathBuf::from(std::env::var_os("SystemRoot")?)
        .join("Microsoft.NET\\Framework64\\v4.0.30319");
    let compiler = framework.join("csc.exe");
    if !compiler.is_file() {
        eprintln!("skipped: no csc.exe on this PC");
        return None;
    }
    let (source, references): (&str, &[&str]) = match kind {
        "forms" => (include_str!("tests/forms.cs"), &[]),
        "invoice" => (include_str!("tests/invoice.cs"), &[]),
        "wpf" => (
            include_str!("tests/wpf.cs"),
            &[
                "WPF\\PresentationFramework.dll",
                "WPF\\PresentationCore.dll",
                "WPF\\WindowsBase.dll",
                "System.Xaml.dll",
            ],
        ),
        _ => panic!("no .NET app {kind}"),
    };
    let folder = pictures().with_file_name("outside-apps");
    std::fs::create_dir_all(&folder).unwrap();
    let exe = folder.join(format!("{kind}.exe"));
    let code = folder.join(format!("{kind}.cs"));
    if exe.is_file() && std::fs::read_to_string(&code).is_ok_and(|built| built == source) {
        return Some(exe);
    }
    std::fs::write(&code, source).unwrap();
    let mut build = std::process::Command::new(compiler);
    build.args(["/nologo", "/target:winexe", "/optimize"]);
    build.arg(format!("/out:{}", exe.display()));
    for reference in references {
        build.arg(format!("/r:{}", framework.join(reference).display()));
    }
    let output = build.arg(&code).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    Some(exe)
}

fn open_dotnet(kind: &str, args: &[&str]) -> Option<Outside> {
    let exe = dotnet(kind)?;
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let mut way = Outside::open(&exe, &args, &Start::default()).unwrap();
    assert!(way.settle(Duration::from_secs(20)).unwrap(), "never ready");
    Some(way)
}

fn pictures() -> PathBuf {
    let folder = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("outside-pictures");
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn get<'a>(controls: &'a [Control], id: &str) -> &'a Control {
    controls
        .iter()
        .find(|control| control.id == id)
        .unwrap_or_else(|| panic!("no control {id} in {:#?}", brief(controls)))
}

fn brief(controls: &[Control]) -> Vec<String> {
    controls
        .iter()
        .map(|control| {
            format!(
                "{} {} {:?} {},{} {}x{} {}",
                control.id,
                control.role,
                control.name,
                control.bounds.x,
                control.bounds.y,
                control.bounds.width,
                control.bounds.height,
                control.state
            )
        })
        .collect()
}

fn step(way: &mut Outside, step: &str) {
    let winstage::Step::Action(action) = step.parse().unwrap() else {
        panic!("{step} is not an action");
    };
    let start = Instant::now();
    way.perform(&action)
        .unwrap_or_else(|error| panic!("{step}: {error}"));
    way.settle(Duration::from_secs(5)).unwrap();
    eprintln!("{step}: {:.0?}", start.elapsed());
}

/// How many pixels of a picture have this colour, as red, green, blue.
fn count(shot: &crate::way::Shot, colour: [u8; 3]) -> usize {
    let wanted = [colour[2], colour[1], colour[0]];
    shot.frame
        .bgra()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[..3] == wanted)
        .count()
}

fn texts(controls: &[Control]) -> Vec<&str> {
    controls
        .iter()
        .filter(|control| control.role == "text")
        .map(|control| control.name.as_str())
        .collect()
}

const RED: [u8; 3] = [200, 0, 0];
const GREEN: [u8; 3] = [0, 160, 0];

#[test]
fn win32_controls_actions_and_pictures() {
    let mut way = open_native("plain");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "change-label").role, "button");
    assert_eq!(get(&controls, "not-now").state["enabled"], false);
    assert_eq!(texts(&controls), ["READY"]);
    let before = way.picture(None).unwrap();
    assert_eq!(before.trust, Trust::Good);
    assert!(count(&before, RED) > 5000 && count(&before, GREEN) == 0);

    // A native button, through the message it takes.
    step(&mut way, "click:change-label");
    assert_eq!(way.windows().unwrap()[0].title, "Stage: CHANGED");
    let controls = way.controls().unwrap();
    assert_eq!(texts(&controls), ["CHANGED"]);
    let after = way.picture(None).unwrap();
    assert_eq!(after.trust, Trust::Good);
    assert!(count(&after, GREEN) > 5000 && count(&after, RED) == 0);

    step(&mut way, "click:edit");
    step(&mut way, "type:héllo wörld");
    // It replaces what is there, and may leave nothing.
    step(&mut way, "set:edit=");
    assert_eq!(get(&way.controls().unwrap(), "edit").state["value"], "");
    step(&mut way, "set:edit=wörld");
    step(&mut way, "set:edit=héllo wörld");
    let button = way.perform(&Action::Set {
        id: "change-label".into(),
        text: "x".into(),
    });
    assert!(button.unwrap_err().to_string().contains("is a button"));
    step(&mut way, "click:Wrap lines");
    step(&mut way, "click:beta");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "edit").state["value"], "héllo wörld");
    assert_eq!(get(&controls, "wrap-lines").state["checked"], true);
    assert_eq!(get(&controls, "beta").state["selected"], true);
    assert!(get(&controls, "alpha").state["selected"].is_null());

    // The app asks Windows whether Ctrl is down when the S arrives.
    step(&mut way, "key:Ctrl+S");
    assert_eq!(way.windows().unwrap()[0].title, "Stage: SAVED");

    let disabled = way.perform(&Action::Click("not-now".into())).unwrap_err();
    assert!(disabled.to_string().contains("disabled"), "{disabled}");
    let unknown = way.perform(&Action::Click("nothing".into())).unwrap_err();
    assert!(unknown.to_string().contains("no control"), "{unknown}");

    step(&mut way, "resize:700x500");
    let bounds = way.windows().unwrap()[0].bounds;
    assert_eq!([bounds.width, bounds.height], [700, 500]);
    assert_eq!(way.exited(), None);
    assert_eq!(way.notes(), Vec::<String>::new());
}

#[test]
fn a_row_of_a_list_with_columns_is_chosen_and_opened() {
    let mut way = open_native("plain");
    way.controls().unwrap();
    step(&mut way, "click:Two");
    let controls = way.controls().unwrap();
    assert_eq!(
        get(&controls, "two").state["selected"],
        true,
        "{:#?}",
        brief(&controls)
    );
    assert_eq!(texts(&controls), ["READY"]);
    step(&mut way, "key:Enter");
    assert_eq!(way.windows().unwrap()[0].title, "Stage: OPENED 1");
    step(&mut way, "double-click:Three");
    assert_eq!(way.windows().unwrap()[0].title, "Stage: OPENED 2");
}

#[test]
fn win32_dialogs_and_menus_are_windows_of_the_app() {
    let mut way = open_native("plain");
    way.controls().unwrap();
    step(&mut way, "click:ask-first");
    let windows = way.windows().unwrap();
    assert_eq!(windows.len(), 2, "{windows:#?}");
    assert_eq!(windows[1].title, "Confirm");
    assert_eq!(windows[1].owner, Some(windows[0].handle));
    assert!(windows[1].foreground && !windows[0].foreground);
    let controls = way.controls().unwrap();
    assert!(
        texts(&controls).contains(&"Really?"),
        "{:#?}",
        brief(&controls)
    );
    assert_eq!(get(&controls, "ok").state["window"], windows[1].handle);
    let dialog = way.picture(Some(windows[1].handle)).unwrap();
    assert_eq!(dialog.trust, Trust::Good);
    assert_eq!(
        dialog.frame.size(),
        [windows[1].bounds.width, windows[1].bounds.height]
    );

    step(&mut way, "click:ok");
    let windows = way.windows().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].title, "Stage: CONFIRMED");
}

/// What a person cannot do either while a dialog is open.
fn refused_behind(way: &mut Outside, dialog: &str, steps: &[&str]) {
    for text in steps {
        let winstage::Step::Action(action) = text.parse().unwrap() else {
            panic!("{text} is not an action");
        };
        let refused = way.perform(&action).expect_err(text).to_string();
        let reason = format!("blocked while \"{dialog}\" is open");
        assert!(refused.contains(&reason), "{text}: {refused}");
    }
}

#[test]
fn nothing_is_used_behind_a_dialog_that_blocks_the_window() {
    let mut way = open_native("plain");
    way.controls().unwrap();
    step(&mut way, "click:edit");
    step(&mut way, "click:ask-first");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "ok").state["focused"], true);
    refused_behind(
        &mut way,
        "Confirm",
        &[
            "click:change-label",
            "click:File",
            "double-click:two",
            "hover:change-label",
            "mouse-down:change-label",
            "focus:edit",
            "set:edit=x",
        ],
    );
    // Whatever the dialog makes of it, the field behind it gets nothing.
    let _ = way.perform(&Action::Type("x".into()));
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "edit").state["value"], "");
    assert_eq!(way.windows().unwrap()[0].title, "Stage: READY");
    step(&mut way, "click:cancel");
    step(&mut way, "set:edit=x");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "edit").state["value"], "x");
}

#[test]
fn a_win32_menu_bar_opens_and_its_command_arrives() {
    let mut way = open_native("plain");
    way.controls().unwrap();
    step(&mut way, "click:File");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "mark").role, "menuitem");
    step(&mut way, "click:mark");
    let windows = way.windows().unwrap();
    assert_eq!(windows.len(), 1, "{windows:#?}");
    assert_eq!(windows[0].title, "Stage: MARKED");
}

#[test]
fn each_step_sees_what_the_one_before_it_did() {
    let mut way = open_native("plain");
    way.controls().unwrap();
    // The rows move up, and Two is where One was.
    for text in ["click:one", "click:remove-row", "click:two", "key:Enter"] {
        step(&mut way, text);
    }
    assert_eq!(way.windows().unwrap()[0].title, "Stage: OPENED 0");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "two").state["selected"], true);
    // The text enables the button.
    step(&mut way, "set:edit=milk");
    step(&mut way, "click:keep-text");
    assert_eq!(way.windows().unwrap()[0].title, "Stage: KEPT");
    let gone = way.perform(&Action::Click("one".into())).unwrap_err();
    assert!(gone.to_string().contains("no control"), "{gone}");
}

#[test]
fn a_greyed_entry_of_a_menu_does_nothing_and_another_menu_is_not_the_one() {
    let mut way = open_native("plain");
    way.controls().unwrap();
    step(&mut way, "click:File");
    let grey = way.perform(&Action::Click("Locked".into())).unwrap_err();
    assert!(grey.to_string().contains("is disabled"), "{grey}");
    way.settle(Duration::from_secs(5)).unwrap();
    assert_eq!(way.windows().unwrap()[0].title, "Stage: READY");
    // With the first menu still open.
    step(&mut way, "click:Help");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "about").role, "menuitem");
    assert!(!controls.iter().any(|control| control.id == "mark"));
}

#[test]
fn an_entry_of_a_menu_that_stays_open_is_clicked_once() {
    let Some(mut way) = open_dotnet("forms", &[]) else {
        return;
    };
    way.controls().unwrap();
    step(&mut way, "click:File");
    // This app calls all entries but the first one off screen.
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "mark").role, "menuitem");
    assert_eq!(get(&controls, "count").role, "menuitem");
    step(&mut way, "click:Count");
    let windows = way.windows().unwrap();
    assert_eq!(windows[0].title, "Stage: COUNTED 1");
    assert_eq!(windows.len(), 2, "its menu has closed: {windows:#?}");
}

#[test]
fn the_app_goes_on_after_a_dialog_that_is_hidden_and_not_closed() {
    let mut way = open_native("hiding");
    let hide_dialog = |way: &mut Outside| {
        way.controls().unwrap();
        step(way, "click:Help");
        step(way, "click:About");
        assert_eq!(way.windows().unwrap().len(), 2);
        step(way, "key:Escape");
        let windows = way.windows().unwrap();
        assert_eq!(windows[0].title, "Stage: HIDDEN", "{windows:#?}");
        assert_eq!(windows.len(), 1, "{windows:#?}");
        assert!(!windows[0].foreground, "the hidden dialog is not active");
    };
    hide_dialog(&mut way);
    step(&mut way, "click:File");
    assert_eq!(get(&way.controls().unwrap(), "mark").role, "menuitem");
    step(&mut way, "click:Mark");
    assert_eq!(way.windows().unwrap()[0].title, "Stage: MARKED");

    hide_dialog(&mut way);
    step(&mut way, "key:Ctrl+S");
    let windows = way.windows().unwrap();
    assert_eq!(windows[0].title, "Stage: SAVED");
    assert!(windows[0].foreground);

    hide_dialog(&mut way);
    step(&mut way, "type:plum");
    assert_eq!(get(&way.controls().unwrap(), "edit").state["value"], "plum");
}

#[test]
fn a_shortcut_arrives_after_a_menu() {
    let mut way = open_native("menus");
    let title = |way: &mut Outside| way.windows().unwrap()[0].title.clone();
    way.controls().unwrap();
    // Escape closes the menu. The menu bar still has the keyboard.
    step(&mut way, "click:Help");
    step(&mut way, "key:Escape");
    assert_eq!(way.windows().unwrap().len(), 1);
    assert_eq!(title(&mut way), "Stage: IN MENU");
    step(&mut way, "key:Ctrl+S");
    assert_eq!(title(&mut way), "Stage: SAVED");
    // And with the menu still open.
    step(&mut way, "click:Help");
    assert_eq!(way.windows().unwrap().len(), 2);
    step(&mut way, "key:Ctrl+S");
    assert_eq!(title(&mut way), "Stage: SAVED");
    assert_eq!(way.windows().unwrap().len(), 1);
}

/// Fills in a form as a person does: a click, and then only keys.
fn fill_in(way: &mut Outside, first: &str, second: &str) {
    let value = |way: &mut Outside, id: &str| {
        let controls = way.controls().unwrap();
        get(&controls, id).state["value"].clone()
    };
    step(way, &format!("click:{first}"));
    step(way, "type:Ada");
    step(way, "key:Tab");
    step(way, "type:Lovelace");
    assert_eq!(value(way, first), "Ada");
    assert_eq!(value(way, second), "Lovelace");
}

/// And back to the first field.
fn go_back(way: &mut Outside, first: &str, second: &str) {
    let value = |way: &mut Outside, id: &str| {
        let controls = way.controls().unwrap();
        get(&controls, id).state["value"].clone()
    };
    step(way, "key:Shift+Tab");
    step(way, "key:End");
    step(way, "type: B");
    assert_eq!(value(way, first), "Ada B");
    assert_eq!(value(way, second), "Lovelace");
}

#[test]
fn tab_goes_to_the_next_field_of_a_win32_form() {
    let mut way = open_native("form");
    way.controls().unwrap();
    fill_in(&mut way, "first-name", "last-name");
    go_back(&mut way, "first-name", "last-name");
}

#[test]
fn tab_goes_to_the_next_field_of_a_winforms_form() {
    let Some(mut way) = open_dotnet("invoice", &[]) else {
        return;
    };
    way.controls().unwrap();
    fill_in(&mut way, "item", "quantity");
    go_back(&mut way, "item", "quantity");
}

#[test]
fn tab_goes_to_the_next_field_of_a_wpf_form() {
    let Some(mut way) = open_dotnet("wpf", &[]) else {
        return;
    };
    way.controls().unwrap();
    fill_in(&mut way, "input", "last");
    // It would go on instead of back.
    let back = way.perform(&Action::Key("Shift+Tab".into())).unwrap_err();
    assert!(
        back.to_string().contains("does not see Ctrl, Shift or Alt"),
        "{back}"
    );
    step(&mut way, "type:!");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "last").state["value"], "Lovelace!");
}

#[test]
fn a_tab_that_moves_nothing_is_not_followed_by_text_in_the_wrong_field() {
    let mut way = open_native("form-without-tab");
    way.controls().unwrap();
    step(&mut way, "click:first-name");
    step(&mut way, "type:Ada");
    step(&mut way, "key:Tab");
    let typed = way.perform(&Action::Type("Lovelace".into())).unwrap_err();
    let typed = typed.to_string();
    assert!(
        typed.contains("did not move the focus out of first-name"),
        "{typed}"
    );
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "first-name").state["value"], "Ada");
    assert_eq!(get(&controls, "last-name").state["value"], "");
    // Another key stays in the field, and the text after it too.
    step(&mut way, "click:first-name");
    step(&mut way, "key:Right");
    step(&mut way, "type: B");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "first-name").state["value"], "Ada B");
    // A click says it again.
    step(&mut way, "click:last-name");
    step(&mut way, "type:Lovelace");
    assert_eq!(
        get(&way.controls().unwrap(), "last-name").state["value"],
        "Lovelace"
    );
}

#[test]
fn a_window_with_hundreds_of_controls_is_read_whole() {
    let mut way = open_native("many");
    let start = Instant::now();
    let controls = way.controls().unwrap();
    eprintln!("{} controls in {:.0?}", controls.len(), start.elapsed());
    assert!(controls.iter().any(|control| control.name == "Note 699"));
    assert!(controls.len() > 700 && !way.is_cut());
}

#[test]
fn a_field_and_its_label_are_not_mixed_up() {
    let Some(mut way) = open_dotnet("invoice", &[]) else {
        return;
    };
    let controls = way.controls().unwrap();
    // The field has the short ID, and that of the label above it says what it is.
    assert_eq!(get(&controls, "item").role, "edit");
    assert_eq!(get(&controls, "quantity").role, "edit");
    assert_eq!(get(&controls, "item-text").role, "text");

    let label = way.perform(&Action::Focus("item-text".into())).unwrap_err();
    let label = label.to_string();
    assert!(label.contains("takes no focus"), "{label}");
    assert!(label.contains("Did you mean item?"), "{label}");

    for text in ["set:item=Pen", "set:quantity=5", "set:quantity=3"] {
        step(&mut way, text);
    }
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "item").state["value"], "Pen");
    assert_eq!(get(&controls, "quantity").state["value"], "3");
    step(&mut way, "click:add");
    assert!(
        texts(&way.controls().unwrap()).contains(&"Added 3 x Pen"),
        "{:#?}",
        brief(&way.controls().unwrap())
    );

    // Text for a field that takes none is not lost without a word.
    step(&mut way, "focus:total");
    let fixed = way.perform(&Action::Type("9".into())).unwrap_err();
    assert!(fixed.to_string().contains("read-only"), "{fixed}");
}

#[test]
fn several_apps_at_once_stay_apart() {
    let opened: Vec<_> = (0..3)
        .map(|_| std::thread::spawn(|| open_native("plain")))
        .collect();
    let mut ways: Vec<Outside> = opened.into_iter().map(|way| way.join().unwrap()).collect();
    step(&mut ways[1], "click:change-label");
    let titles: Vec<String> = ways
        .iter_mut()
        .map(|way| {
            assert!(!way.controls().unwrap().is_empty());
            way.windows().unwrap()[0].title.clone()
        })
        .collect();
    assert_eq!(titles, ["Stage: READY", "Stage: CHANGED", "Stage: READY"]);
}

#[test]
fn settle_waits_for_a_slow_start_but_not_for_what_never_stops() {
    let start = Instant::now();
    let mut slow = open_native("slow");
    assert!(start.elapsed() > Duration::from_millis(400));
    assert_eq!(texts(&slow.controls().unwrap()), ["READY"]);
    assert_eq!(slow.notes(), Vec::<String>::new());

    // A dot that moves for ever, and a click on top of it.
    let mut spin = open_native("spin");
    let start = Instant::now();
    assert!(spin.settle(Duration::from_secs(10)).unwrap());
    let waited = start.elapsed();
    assert!(waited < Duration::from_secs(2), "{waited:?}");
    let notes = spin.notes();
    assert!(
        notes.len() == 1 && notes[0].contains("keeps changing"),
        "{notes:?}"
    );
    step(&mut spin, "click:change-label");
    assert_eq!(spin.windows().unwrap()[0].title, "Stage: CHANGED");
    assert_eq!(spin.notes(), Vec::<String>::new(), "said only once");
}

#[test]
fn an_app_that_hangs_gets_an_answer_in_time() {
    let mut way = open_native("plain");
    way.controls().unwrap();
    way.perform(&Action::Click("hang".into())).unwrap();
    let start = Instant::now();
    assert!(!way.settle(Duration::from_millis(700)).unwrap());
    let controls = way.controls();
    eprintln!("controls: {:.0?}", start.elapsed());
    let picture = way.picture(None).map(|shot| shot.trust);
    eprintln!("picture: {:.0?}", start.elapsed());
    // They are known without a word from the app.
    let windows = way.windows().unwrap();
    let took = start.elapsed();
    eprintln!(
        "hung: {} controls, picture {picture:?}, {took:.0?}",
        controls.as_ref().map_or(0, Vec::len)
    );
    assert_eq!(windows[0].title, "Stage: READY");
    assert!(took < Duration::from_secs(8), "{took:?}");
    let notes = way.notes();
    assert!(
        notes.iter().any(|note| note.contains("does not answer")),
        "{notes:?}"
    );
}

#[test]
fn an_app_that_is_busy_for_a_while_is_waited_for() {
    let mut way = open_native("busy");
    let before = way.controls().unwrap().len();
    way.perform(&Action::Click("hang".into())).unwrap();
    let controls = way.controls().unwrap();
    assert_eq!(controls.len(), before);
    way.settle(Duration::from_secs(10)).unwrap();
    assert_eq!(texts(&way.controls().unwrap()), ["WAS BUSY"]);
}

#[test]
fn the_end_does_not_wait_for_an_app_that_is_busy() {
    for kind in ["native", "forms", "wpf"] {
        let mut way = match kind {
            "native" => open_native("plain"),
            _ => match open_dotnet(kind, &["busy"]) {
                Some(way) => way,
                None => continue,
            },
        };
        way.controls().unwrap();
        let hang = if kind == "native" {
            "hang"
        } else {
            "changeButton"
        };
        way.perform(&Action::Click(hang.into())).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        drop(way);
        let took = start.elapsed();
        eprintln!("{kind}: ended after {took:.0?}");
        assert!(took < Duration::from_secs(3), "{kind}: {took:?}");
    }
}

#[test]
fn a_direct2d_window_gets_no_good_picture_and_says_so() {
    let mut way = open_native("d2d");
    let controls = way.controls().unwrap();
    assert_eq!(texts(&controls), ["READY"]);
    let shot = way.picture(None).unwrap();
    shot.frame.save_png(pictures().join("d2d.png")).unwrap();
    eprintln!("d2d picture: {:?}", shot.trust);
    assert_ne!(shot.trust, Trust::Good);
    step(&mut way, "click:change-label");
    assert_eq!(texts(&way.controls().unwrap()), ["CHANGED"]);
    let notes = way.notes();
    assert!(
        notes.iter().any(|note| note.contains("library")),
        "{notes:?}"
    );
}

/// The same walk through both .NET test apps, which have the same controls.
fn walk_dotnet(way: &mut Outside, true_pictures: bool, native: bool) {
    let title = |way: &mut Outside| way.windows().unwrap()[0].title.clone();
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "changeButton").role, "button");
    assert_eq!(get(&controls, "off").state["enabled"], false);
    assert_eq!(texts(&controls), ["READY"]);
    let before = way.picture(None).unwrap();
    if true_pictures {
        assert_eq!(before.trust, Trust::Good);
        assert!(count(&before, RED) > 3000 && count(&before, GREEN) == 0);
    }

    step(way, "set:input=wörld=");
    assert_eq!(
        get(&way.controls().unwrap(), "input").state["value"],
        "wörld="
    );
    step(way, "set:input=");
    step(way, "click:input");
    step(way, "type:héllo");
    assert_eq!(
        get(&way.controls().unwrap(), "input").state["value"],
        "héllo"
    );
    step(way, "click:changeButton");
    assert_eq!(title(way), "Stage: CHANGED héllo");
    assert_eq!(texts(&way.controls().unwrap()), ["CHANGED héllo"]);
    let after = way.picture(None).unwrap();
    if true_pictures {
        assert_eq!(after.trust, Trust::Good);
        assert!(count(&after, GREEN) > 3000 && count(&after, RED) == 0);
    }

    step(way, "click:wrap");
    step(way, "click:Beta");
    let controls = way.controls().unwrap();
    assert_eq!(get(&controls, "wrap").state["checked"], true);
    assert_eq!(get(&controls, "beta").state["selected"], true);
    assert_eq!(title(way), "Stage: PICKED Beta");

    step(way, "click:ask");
    let windows = way.windows().unwrap();
    assert_eq!(windows.len(), 2, "{windows:#?}");
    assert_eq!(windows[1].title, "Confirm");
    let controls = way.controls().unwrap();
    assert!(
        texts(&controls).contains(&"Really?"),
        "{:#?}",
        brief(&controls)
    );
    refused_behind(
        way,
        "Confirm",
        &["click:wrap", "set:input=x", "focus:input", "click:Beta"],
    );
    step(way, "click:OK");
    assert_eq!(title(way), "Stage: CONFIRMED");

    if native {
        // The menu opens as a window of its own.
        step(way, "click:File");
        let controls = way.controls().unwrap();
        assert_eq!(get(&controls, "mark").role, "menuitem");
        step(way, "click:mark");
        assert_eq!(title(way), "Stage: MARKED");
    } else {
        // WPF may close a menu at once when its window is not in front. Then
        // that is said. A menu that stays open must work.
        match way.perform(&Action::Click("File".into())) {
            Ok(()) => {
                way.settle(Duration::from_secs(5)).unwrap();
                step(way, "click:Mark");
                assert_eq!(title(way), "Stage: MARKED");
            }
            Err(closed) => assert!(closed.to_string().contains("did not open"), "{closed}"),
        }
    }

    // WPF asks for the keys in a way that messages do not answer.
    if native {
        step(way, "click:input");
        step(way, "key:Ctrl+S");
        assert_eq!(title(way), "Stage: SAVED");
    }
}

#[test]
fn winforms_controls_actions_and_pictures() {
    let Some(mut way) = open_dotnet("forms", &[]) else {
        return;
    };
    walk_dotnet(&mut way, true, true);
    assert_eq!(way.notes(), Vec::<String>::new());
}

#[test]
fn wpf_controls_and_actions_work_and_its_picture_is_known_to_be_blank() {
    let Some(mut way) = open_dotnet("wpf", &[]) else {
        return;
    };
    assert_eq!(way.picture(None).unwrap().trust, Trust::Blank);
    let notes = way.notes();
    assert!(
        notes.len() == 1 && notes[0].contains("SoftwareOnly"),
        "{notes:?}"
    );
    walk_dotnet(&mut way, false, false);
}

#[test]
fn wpf_that_renders_in_software_gives_true_pictures() {
    let Some(mut way) = open_dotnet("wpf", &["soft"]) else {
        return;
    };
    walk_dotnet(&mut way, true, false);
    assert_eq!(way.notes(), Vec::<String>::new());
}

/// Prints what an app looks like from outside, and saves pictures. For a
/// person to read. `EXPLORE` is a kind of test app, or a path with arguments
/// separated by `|`. `EXPLORE_STEPS` are steps separated by `;`.
#[test]
#[ignore = "prints, checks nothing"]
fn explore() {
    let kind = std::env::var("EXPLORE").unwrap_or("plain".into());
    let start = Instant::now();
    let (mut way, name) = match kind.as_str() {
        "forms" | "wpf" => (open_dotnet(&kind, &[]).unwrap(), kind.clone()),
        "wpf-soft" => (open_dotnet("wpf", &["soft"]).unwrap(), kind.clone()),
        path if path.contains('\\') => {
            let mut parts = path.split('|');
            let exe = PathBuf::from(parts.next().unwrap());
            let args: Vec<OsString> = parts.map(OsString::from).collect();
            let mut way = Outside::open(&exe, &args, &Start::default()).unwrap();
            let settled = way.settle(Duration::from_secs(20)).unwrap();
            eprintln!("settled: {settled}");
            let name = exe.file_stem().unwrap().to_string_lossy().into_owned();
            (way, name)
        }
        _ => (open_native(&kind), kind.clone()),
    };
    eprintln!("ready after {:.0?}", start.elapsed());
    let look = |way: &mut Outside, stage: &str| {
        let start = Instant::now();
        let windows = way.windows().unwrap();
        eprintln!("{windows:?} in {:.0?}", start.elapsed());
        let start = Instant::now();
        match way.controls() {
            Ok(controls) => eprintln!(
                "{} controls in {:.0?} {:#?}",
                controls.len(),
                start.elapsed(),
                brief(&controls)
            ),
            Err(error) => eprintln!("controls: {error}"),
        }
        for (index, window) in windows.iter().enumerate() {
            let start = Instant::now();
            match way.picture(Some(window.handle)) {
                Ok(shot) => {
                    eprintln!(
                        "picture {index} {:?} in {:.0?}",
                        shot.trust,
                        start.elapsed()
                    );
                    let file = format!("explore-{name}-{stage}-{index}.png");
                    shot.frame.save_png(pictures().join(file)).unwrap();
                }
                Err(error) => eprintln!("picture {index}: {error}"),
            }
        }
        eprintln!("notes {:#?}", way.notes());
    };
    look(&mut way, "0");
    let steps = std::env::var("EXPLORE_STEPS").unwrap_or_default();
    for (index, step) in steps.split(';').filter(|step| !step.is_empty()).enumerate() {
        let winstage::Step::Action(action) = step.parse().unwrap() else {
            panic!("{step} is not an action");
        };
        let start = Instant::now();
        let done = way.perform(&action);
        eprintln!("performed in {:.0?}", start.elapsed());
        let settled = way.settle(Duration::from_secs(5));
        eprintln!(
            "== {step}: {done:?}, settled {settled:?}, {:.0?}",
            start.elapsed()
        );
        let start = Instant::now();
        let again = way.settle(Duration::from_secs(5));
        eprintln!("settled again {again:?} in {:.0?}", start.elapsed());
        look(&mut way, &(index + 1).to_string());
    }
}
