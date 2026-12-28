//! A small Win32 app for the tests, with native controls and its own drawing.
//! It knows nothing of winstage. It starts only on a winstage desktop.

use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::*,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::{HSTRING, PCWSTR, w},
};

const CHANGE: usize = 101;
const INPUT: usize = 102;
const STATUS: usize = 103;
const WRAP: usize = 104;
const LIST: usize = 105;
const ASK: usize = 106;
const SIZE: usize = 107;
const HANG: usize = 109;
const ROWS: usize = 110;
const REMOVE: usize = 111;
const KEEP: usize = 112;
const FIELDS: usize = 120;
const MARK: usize = 201;
const LOCKED: usize = 202;
const ABOUT: usize = 203;
const SAVE: usize = 301;

static STATUS_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// 0 at the start, 1 once the label has changed.
static CHANGED: AtomicU32 = AtomicU32::new(0);
static TICKS: AtomicU32 = AtomicU32::new(0);
static TARGET: AtomicIsize = AtomicIsize::new(0);
static SOFTWARE: AtomicU32 = AtomicU32::new(0);
static TELLS_MENUS: AtomicU32 = AtomicU32::new(0);
/// For how many seconds Hang takes no messages. 0 is for ever.
static BUSY: AtomicU32 = AtomicU32::new(0);
/// The dialog of the kind `hiding`, which About shows.
static DIALOG: AtomicIsize = AtomicIsize::new(0);

/// `plain`, `spin` (never stops moving), `slow` (takes a while to start),
/// `d2d` (draws with a Direct2D window target) or `d2d-soft` (the same,
/// rendered in software), `form` (two fields to fill in with the keys of a
/// dialog), `form-without-tab` (the same, but it takes no such keys),
/// `many` (hundreds of texts), `busy` (Hang ends after three seconds), `hiding` (its dialog is hidden and not closed) or
/// `menus` (says in its title whether a menu has the keyboard).
pub fn run(kind: &str) {
    if kind == "slow" {
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
    let d2d = kind.starts_with("d2d");
    SOFTWARE.store((kind == "d2d-soft").into(), Ordering::SeqCst);
    TELLS_MENUS.store((kind == "menus").into(), Ordering::SeqCst);
    BUSY.store(if kind == "busy" { 3 } else { 0 }, Ordering::SeqCst);
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let class = w!("winstage test app");
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(if d2d { d2d_proc } else { window_proc }),
            hInstance: instance,
            lpszClassName: class,
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&window_class), 0);
        let bar = CreateMenu().unwrap();
        let file = CreatePopupMenu().unwrap();
        AppendMenuW(file, MF_STRING, MARK, w!("Mark")).unwrap();
        AppendMenuW(file, MF_STRING | MF_GRAYED, LOCKED, w!("Locked")).unwrap();
        AppendMenuW(bar, MF_POPUP, file.0 as usize, w!("File")).unwrap();
        let help = CreatePopupMenu().unwrap();
        AppendMenuW(help, MF_STRING, ABOUT, w!("About")).unwrap();
        AppendMenuW(bar, MF_POPUP, help.0 as usize, w!("Help")).unwrap();
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Stage: READY"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            100,
            100,
            560,
            420,
            None,
            (!d2d).then_some(bar),
            Some(instance),
            None,
        )
        .unwrap();
        if kind.starts_with("form") {
            add_fields(hwnd);
        }
        if kind == "many" {
            add_many(hwnd);
        }
        if kind == "hiding" {
            add_dialog(hwnd, instance);
        }
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        if kind == "spin" {
            SetTimer(Some(hwnd), 1, 30, None);
        }
        if d2d {
            SetTimer(Some(hwnd), 1, 100, None);
        }
        let keys = [ACCEL {
            fVirt: FCONTROL | FVIRTKEY,
            key: b'S'.into(),
            cmd: SAVE as u16,
        }];
        let keys = CreateAcceleratorTableW(&keys).unwrap();
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let dialog = HWND(DIALOG.load(Ordering::SeqCst) as *mut _);
            let escape = message.message == WM_KEYDOWN && message.wParam.0 == 0x1B;
            if !dialog.is_invalid() && escape {
                if message.hwnd == dialog || IsChild(dialog, message.hwnd).as_bool() {
                    SendMessageW(dialog, WM_CLOSE, None, None);
                } else {
                    let mut class = [0u16; 64];
                    let length = GetClassNameW(message.hwnd, &mut class) as usize;
                    let class = String::from_utf16_lossy(&class[..length]);
                    set_status(hwnd, &format!("ESCAPE WENT TO {class} OUTSIDE THE DIALOG"));
                }
                continue;
            }
            if TranslateAcceleratorW(hwnd, keys, &message) == 0
                && !(kind == "form" && IsDialogMessageW(hwnd, &message).as_bool())
            {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

/// Each with a label before it.
unsafe fn add_fields(parent: HWND) {
    let border = WS_BORDER.0 | ES_AUTOHSCROLL as u32 | WS_TABSTOP.0;
    for (index, label) in [w!("First name"), w!("Last name")].into_iter().enumerate() {
        let y = 300 + index as i32 * 26;
        let id = FIELDS + index;
        unsafe {
            child(parent, w!("STATIC"), label, 0, [20, y, 70, 22], id + 10);
            child(parent, w!("EDIT"), w!(""), border, [100, y, 120, 22], id);
        }
    }
}

unsafe fn add_dialog(owner: HWND, instance: HINSTANCE) {
    unsafe {
        let class = w!("winstage test dialog");
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(dialog_proc),
            hInstance: instance,
            lpszClassName: class,
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&window_class), 0);
        let dialog = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Look for"),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            200,
            200,
            260,
            120,
            Some(owner),
            None,
            Some(instance),
            None,
        )
        .unwrap();
        let border = WS_BORDER.0 | WS_TABSTOP.0;
        child(
            dialog,
            w!("EDIT"),
            w!(""),
            border,
            [20, 20, 160, 24],
            FIELDS,
        );
        DIALOG.store(dialog.0 as isize, Ordering::SeqCst);
    }
}

/// Escape and the X hide it. Windows leaves it the active window, since the app
/// is not in front.
unsafe extern "system" fn dialog_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if message != WM_CLOSE {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        let _ = ShowWindow(hwnd, SW_HIDE);
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            set_status(owner, "HIDDEN");
        }
        LRESULT(0)
    }
}

unsafe fn add_many(parent: HWND) {
    for index in 0..700 {
        let text = HSTRING::from(format!("Note {index}"));
        let place = [index % 45 * 12, 200 + index / 45 * 10, 11, 9];
        unsafe {
            child(parent, w!("STATIC"), PCWSTR(text.as_ptr()), 0, place, 0);
        }
    }
}

/// A list with columns, where only the icon and the first text of a row take a
/// click. What Windows' own list views are by default.
unsafe fn add_rows(parent: HWND) {
    #[repr(C)]
    struct Column {
        mask: u32,
        format: i32,
        width: i32,
        text: *const u16,
        rest: [i32; 8],
    }
    #[repr(C)]
    struct Row {
        mask: u32,
        item: i32,
        sub: i32,
        state: [u32; 2],
        text: *const u16,
        rest: [isize; 8],
    }
    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn InitCommonControls();
    }
    const LVS_REPORT: u32 = 1;
    const LVS_SHOWSELALWAYS: u32 = 8;
    const LVM_INSERTITEMW: u32 = 0x104D;
    const LVM_INSERTCOLUMNW: u32 = 0x1061;
    unsafe {
        InitCommonControls();
        let style = WS_BORDER.0 | WS_TABSTOP.0 | LVS_REPORT | LVS_SHOWSELALWAYS;
        let place = [240, 210, 290, 100];
        let list = child(parent, w!("SysListView32"), w!("Rows"), style, place, ROWS);
        let column = Column {
            mask: 0x2 | 0x4,
            format: 0,
            width: 260,
            text: w!("Name").as_ptr(),
            rest: [0; 8],
        };
        let column = LPARAM(&raw const column as isize);
        SendMessageW(list, LVM_INSERTCOLUMNW, Some(WPARAM(0)), Some(column));
        for (item, text) in [w!("One"), w!("Two"), w!("Three")].iter().enumerate() {
            let row = Row {
                mask: 0x1,
                item: item as i32,
                sub: 0,
                state: [0; 2],
                text: text.as_ptr(),
                rest: [0; 8],
            };
            let row = LPARAM(&raw const row as isize);
            SendMessageW(list, LVM_INSERTITEMW, None, Some(row));
        }
    }
}

unsafe fn child(
    parent: HWND,
    class: PCWSTR,
    text: PCWSTR,
    style: u32,
    place: [i32; 4],
    id: usize,
) -> HWND {
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            text,
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
            place[0],
            place[1],
            place[2],
            place[3],
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap()
    }
}

/// Its place in the list, or -1.
unsafe fn selected_row(list: HWND) -> isize {
    const LVM_GETNEXTITEM: u32 = 0x100C;
    const LVNI_SELECTED: isize = 2;
    let none_before = Some(WPARAM(usize::MAX));
    let selected = Some(LPARAM(LVNI_SELECTED));
    unsafe { SendMessageW(list, LVM_GETNEXTITEM, none_before, selected).0 }
}

fn set_status(hwnd: HWND, text: &str) {
    CHANGED.store(1, Ordering::SeqCst);
    unsafe {
        let status = HWND(STATUS_WINDOW.load(Ordering::SeqCst) as *mut _);
        let _ = SetWindowTextW(status, &HSTRING::from(text));
        let _ = SetWindowTextW(hwnd, &HSTRING::from(format!("Stage: {text}")));
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_CREATE => {
                const TAB: u32 = WS_TABSTOP.0;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Change label"),
                    TAB,
                    [20, 20, 140, 30],
                    CHANGE,
                );
                let border = WS_BORDER.0 | ES_AUTOHSCROLL as u32 | TAB;
                child(hwnd, w!("EDIT"), w!(""), border, [180, 20, 160, 28], INPUT);
                let status = child(
                    hwnd,
                    w!("STATIC"),
                    w!("READY"),
                    0,
                    [20, 70, 300, 24],
                    STATUS,
                );
                STATUS_WINDOW.store(status.0 as isize, Ordering::SeqCst);
                let check = BS_AUTOCHECKBOX as u32 | TAB;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Wrap lines"),
                    check,
                    [20, 110, 140, 24],
                    WRAP,
                );
                let list = child(
                    hwnd,
                    w!("LISTBOX"),
                    w!(""),
                    WS_BORDER.0 | LBS_NOTIFY as u32,
                    [180, 110, 160, 80],
                    LIST,
                );
                for entry in [w!("Alpha"), w!("Beta"), w!("Gamma")] {
                    SendMessageW(
                        list,
                        LB_ADDSTRING,
                        None,
                        Some(LPARAM(entry.as_ptr() as isize)),
                    );
                }
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Ask first"),
                    TAB,
                    [20, 150, 140, 30],
                    ASK,
                );
                let combo = child(
                    hwnd,
                    w!("COMBOBOX"),
                    w!(""),
                    CBS_DROPDOWNLIST as u32 | TAB,
                    [360, 110, 140, 200],
                    SIZE,
                );
                for entry in [w!("Small"), w!("Medium"), w!("Large")] {
                    SendMessageW(
                        combo,
                        CB_ADDSTRING,
                        None,
                        Some(LPARAM(entry.as_ptr() as isize)),
                    );
                }
                SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(0)), None);
                let off = child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Not now"),
                    TAB,
                    [360, 150, 140, 30],
                    108,
                );
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(off, false);
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Hang"),
                    TAB,
                    [360, 20, 140, 30],
                    HANG,
                );
                add_rows(hwnd);
                let remove = [240, 320, 120, 28];
                child(hwnd, w!("BUTTON"), w!("Remove row"), TAB, remove, REMOVE);
                // Until there is something to keep.
                let keep = [370, 320, 120, 28];
                let keep = child(hwnd, w!("BUTTON"), w!("Keep text"), TAB, keep, KEEP);
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(keep, false);
                LRESULT(0)
            }
            WM_NOTIFY if wparam.0 == ROWS => {
                #[repr(C)]
                struct Header {
                    from: HWND,
                    id: usize,
                    code: i32,
                }
                const LVN_ITEMACTIVATE: i32 = -114;
                let header = &*(lparam.0 as *const Header);
                if header.code == LVN_ITEMACTIVATE {
                    let row = selected_row(header.from);
                    set_status(hwnd, &format!("OPENED {row}"));
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                // From a control, the high word says what happened to it.
                let clicked = wparam.0 >> 16 == BN_CLICKED as usize || lparam.0 == 0;
                match wparam.0 & 0xffff {
                    CHANGE if clicked => set_status(hwnd, "CHANGED"),
                    ASK if clicked => {
                        let answer =
                            MessageBoxW(Some(hwnd), w!("Really?"), w!("Confirm"), MB_OKCANCEL);
                        set_status(
                            hwnd,
                            if answer == IDOK {
                                "CONFIRMED"
                            } else {
                                "CANCELLED"
                            },
                        );
                    }
                    HANG if clicked => {
                        let mut seconds = 0;
                        while seconds == 0 || seconds != BUSY.load(Ordering::SeqCst) {
                            std::thread::sleep(std::time::Duration::from_secs(1));
                            seconds += 1;
                        }
                        set_status(hwnd, "WAS BUSY");
                    }
                    MARK => set_status(hwnd, "MARKED"),
                    LOCKED => set_status(hwnd, "UNLOCKED"),
                    REMOVE if clicked => {
                        const LVM_DELETEITEM: u32 = 0x1008;
                        let rows = GetDlgItem(Some(hwnd), ROWS as i32).unwrap();
                        let row = WPARAM(selected_row(rows) as usize);
                        SendMessageW(rows, LVM_DELETEITEM, Some(row), None);
                    }
                    INPUT if wparam.0 >> 16 == EN_CHANGE as usize => {
                        if let Ok(keep) = GetDlgItem(Some(hwnd), KEEP as i32) {
                            let any = GetWindowTextLengthW(HWND(lparam.0 as *mut _)) > 0;
                            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                                keep, any,
                            );
                        }
                    }
                    KEEP if clicked => set_status(hwnd, "KEPT"),
                    SAVE => set_status(hwnd, "SAVED"),
                    ABOUT => {
                        let dialog = HWND(DIALOG.load(Ordering::SeqCst) as *mut _);
                        if !dialog.is_invalid() {
                            set_status(hwnd, "ASKED");
                            let _ = ShowWindow(dialog, SW_SHOW);
                            let field = GetDlgItem(Some(dialog), FIELDS as i32).unwrap();
                            let _ =
                                windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(field));
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_ENTERMENULOOP | WM_EXITMENULOOP if TELLS_MENUS.load(Ordering::SeqCst) == 1 => {
                let inside = message == WM_ENTERMENULOOP;
                set_status(hwnd, if inside { "IN MENU" } else { "OUT OF MENU" });
                LRESULT(0)
            }
            // As editors do. The other kinds leave the focus where it is.
            WM_SETFOCUS if DIALOG.load(Ordering::SeqCst) != 0 => {
                let field = GetDlgItem(Some(hwnd), INPUT as i32).unwrap();
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(field));
                LRESULT(0)
            }
            WM_TIMER => {
                TICKS.fetch_add(1, Ordering::SeqCst);
                let moving = RECT {
                    left: 20,
                    top: 280,
                    right: 220,
                    bottom: 300,
                };
                let _ = InvalidateRect(Some(hwnd), Some(&moving), true);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                // Red at the start, green once the label has changed.
                let colour = if CHANGED.load(Ordering::SeqCst) == 0 {
                    COLORREF(0x0000_00c8)
                } else {
                    COLORREF(0x0000_a000)
                };
                let brush = CreateSolidBrush(colour);
                let area = RECT {
                    left: 20,
                    top: 220,
                    right: 160,
                    bottom: 260,
                };
                FillRect(dc, &area, brush);
                let _ = DeleteObject(brush.into());
                let at = 20 + (TICKS.load(Ordering::SeqCst) % 45) as i32 * 4;
                let dot = RECT {
                    left: at,
                    top: 280,
                    right: at + 16,
                    bottom: 296,
                };
                FillRect(dc, &dot, HBRUSH(GetStockObject(BLACK_BRUSH).0));
                let _ = EndPaint(hwnd, &paint);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// Draws its client area with Direct2D to the window, and has one native button.
unsafe extern "system" fn d2d_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_CREATE => {
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Change label"),
                    0,
                    [20, 20, 140, 30],
                    CHANGE,
                );
                let status = child(
                    hwnd,
                    w!("STATIC"),
                    w!("READY"),
                    0,
                    [20, 70, 300, 24],
                    STATUS,
                );
                STATUS_WINDOW.store(status.0 as isize, Ordering::SeqCst);
                let factory: ID2D1Factory =
                    D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
                let properties = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: if SOFTWARE.load(Ordering::SeqCst) == 1 {
                        D2D1_RENDER_TARGET_TYPE_SOFTWARE
                    } else {
                        D2D1_RENDER_TARGET_TYPE_DEFAULT
                    },
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                };
                let mut client = RECT::default();
                GetClientRect(hwnd, &mut client).unwrap();
                let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: D2D_SIZE_U {
                        width: client.right as u32,
                        height: client.bottom as u32,
                    },
                    ..Default::default()
                };
                let target = factory
                    .CreateHwndRenderTarget(&properties, &window)
                    .unwrap();
                // Lives as long as the app.
                TARGET.store(std::mem::transmute_copy(&target), Ordering::SeqCst);
                std::mem::forget(target);
                LRESULT(0)
            }
            WM_COMMAND if wparam.0 & 0xffff == CHANGE => {
                set_status(hwnd, "CHANGED");
                LRESULT(0)
            }
            WM_TIMER => {
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_PAINT => {
                let raw = TARGET.load(Ordering::SeqCst) as *mut std::ffi::c_void;
                let target = std::mem::ManuallyDrop::new(std::mem::transmute::<
                    *mut std::ffi::c_void,
                    ID2D1HwndRenderTarget,
                >(raw));
                target.BeginDraw();
                let changed = CHANGED.load(Ordering::SeqCst) != 0;
                target.Clear(Some(&D2D1_COLOR_F {
                    r: if changed { 0.0 } else { 0.8 },
                    g: if changed { 0.6 } else { 0.0 },
                    b: 0.2,
                    a: 1.0,
                }));
                let _ = target.EndDraw(None, None);
                let _ = ValidateRect(Some(hwnd), None);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}
