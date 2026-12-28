//! Pictures of a window taken from outside, and how far each can be trusted.
//!
//! `PrintWindow` asks the window to draw into our bitmap. Some renderers do
//! not take part: a Direct2D window target and WPF draw past it, and their
//! part of the picture stays as it was. The bitmap starts out in a colour no
//! app draws, so what stays that way was never drawn.

use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, HMODULE, HWND, RECT},
    Graphics::Gdi::*,
    Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
    System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ},
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};
use winstage::{Frame, Rect, Result};

use super::error;
use crate::way::Trust;

/// Blue, green, red: a colour no app draws.
const UNDRAWN: [u8; 3] = [0xFD, 0x01, 0xFE];
const TILE: u32 = 32;

pub struct Raw {
    pub width: u32,
    pub height: u32,
    pub dpi: f32,
    /// Top-down BGRA. Alpha is not meaningful.
    pub bgra: Vec<u8>,
    /// `PrintWindow` said it drew.
    pub printed: bool,
}

/// The whole window, with its frame and title bar.
pub fn capture(hwnd: HWND) -> Result<Raw> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect)? };
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if width <= 0 || height <= 0 || width > 16384 || height > 16384 {
        return Err(error(format!(
            "the window is {width}x{height} pixels, which cannot be a picture"
        )));
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative: the first row is the top one.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let bytes = width as usize * height as usize * 4;
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let Ok(bitmap) = bitmap else {
            let _ = DeleteDC(dc);
            return Err(error("no memory for a picture of the window"));
        };
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), bytes);
        for pixel in pixels.as_chunks_mut::<4>().0 {
            *pixel = [UNDRAWN[0], UNDRAWN[1], UNDRAWN[2], 0];
        }
        let before = SelectObject(dc, bitmap.into());
        let printed = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
        let _ = GdiFlush();
        // Only what a person sees of it: not the margin Windows adds
        // around a window to make its edge easier to grab.
        let seen = visible_rect(hwnd).unwrap_or(rect);
        let (left, top) = (
            (seen.left - rect.left) as usize,
            (seen.top - rect.top) as usize,
        );
        let (seen_width, seen_height) = (
            (seen.right - seen.left) as usize,
            (seen.bottom - seen.top) as usize,
        );
        let mut bgra = Vec::with_capacity(seen_width * seen_height * 4);
        for row in pixels
            .chunks_exact(width as usize * 4)
            .skip(top)
            .take(seen_height)
        {
            bgra.extend_from_slice(&row[left * 4..(left + seen_width) * 4]);
        }
        let (width, height) = (seen_width, seen_height);
        SelectObject(dc, before);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        let dpi = match GetDpiForWindow(hwnd) {
            0 => 96.0,
            dpi => dpi as f32,
        };
        Ok(Raw {
            width: width as u32,
            height: height as u32,
            dpi,
            bgra,
            printed,
        })
    }
}

/// Where a person sees the window on its desktop. Its rectangle as Windows
/// counts it is larger by a margin that cannot be seen.
pub fn visible_rect(hwnd: HWND) -> Option<RECT> {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetWindowAttribute(hwnd: HWND, attribute: u32, value: *mut RECT, bytes: u32) -> i32;
    }
    const EXTENDED_FRAME_BOUNDS: u32 = 9;
    let (mut outer, mut seen) = (RECT::default(), RECT::default());
    unsafe { GetWindowRect(hwnd, &mut outer).ok()? };
    let bytes = size_of::<RECT>() as u32;
    let known =
        unsafe { DwmGetWindowAttribute(hwnd, EXTENDED_FRAME_BOUNDS, &mut seen, bytes) } >= 0;
    let inside = seen.left >= outer.left
        && seen.top >= outer.top
        && seen.right <= outer.right
        && seen.bottom <= outer.bottom
        && seen.right > seen.left
        && seen.bottom > seen.top;
    Some(if known && inside { seen } else { outer })
}

/// The window's client area within its picture.
pub fn client_area(hwnd: HWND) -> Option<Rect> {
    let mut client = RECT::default();
    let mut origin = Default::default();
    let window = visible_rect(hwnd)?;
    unsafe {
        GetClientRect(hwnd, &mut client).ok()?;
        ClientToScreen(hwnd, &mut origin).ok().ok()?;
    }
    Some(Rect::new(
        origin.x - window.left,
        origin.y - window.top,
        client.right.max(0) as u32,
        client.bottom.max(0) as u32,
    ))
}

impl Raw {
    fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let at = (y as usize * self.width as usize + x as usize) * 4;
        [self.bgra[at], self.bgra[at + 1], self.bgra[at + 2]]
    }

    /// The part of `area` that lies in the picture.
    fn clip(&self, area: Rect) -> Option<[u32; 4]> {
        let left = area.x.max(0) as u32;
        let top = area.y.max(0) as u32;
        let right = (i64::from(area.x) + i64::from(area.width)).clamp(0, self.width.into()) as u32;
        let bottom =
            (i64::from(area.y) + i64::from(area.height)).clamp(0, self.height.into()) as u32;
        (left < right && top < bottom).then_some([left, top, right, bottom])
    }

    /// How much of `area` was never drawn, from 0 to 1.
    fn undrawn(&self, area: Rect) -> f64 {
        let Some([left, top, right, bottom]) = self.clip(area) else {
            return 0.0;
        };
        let mut count = 0u64;
        for y in top..bottom {
            for x in left..right {
                count += u64::from(self.pixel(x, y) == UNDRAWN);
            }
        }
        count as f64 / (u64::from(right - left) * u64::from(bottom - top)) as f64
    }

    /// Whether `area` is one colour all over, so nothing can be read in it.
    pub fn flat(&self, area: Rect) -> bool {
        let Some([left, top, right, bottom]) = self.clip(area) else {
            return false;
        };
        let first = self.pixel(left, top);
        (top..bottom).all(|y| (left..right).all(|x| self.pixel(x, y) == first))
    }

    /// Whether `area` has room for text and shows none: at most two of its
    /// columns hold more than one colour. A line down a margin is one colour
    /// from top to bottom, and a caret is narrow. The strips where scroll
    /// bars are drawn are not counted.
    pub fn plain(&self, area: Rect) -> bool {
        const BARS: u32 = 20;
        let Some([left, top, right, bottom]) = self.clip(area) else {
            return false;
        };
        if right - left < 2 * BARS || bottom - top < 2 * BARS {
            return false;
        }
        let (right, bottom) = (right - BARS, bottom - BARS);
        let mixed = (left..right)
            .filter(|&x| {
                let first = self.pixel(x, top);
                (top..bottom).any(|y| self.pixel(x, y) != first)
            })
            .take(3)
            .count();
        mixed <= 2
    }

    /// Whether `area` looks the same in `other`. Another size is another look.
    pub fn same_in(&self, other: &Raw, area: Rect) -> bool {
        if (self.width, self.height) != (other.width, other.height) {
            return false;
        }
        let Some([left, top, right, bottom]) = self.clip(area) else {
            return false;
        };
        (top..bottom).all(|y| (left..right).all(|x| self.pixel(x, y) == other.pixel(x, y)))
    }

    /// Whether `area` is one colour wherever none of `holes` covers it. Not
    /// when the holes leave less than a sixth of it: a rim says nothing.
    pub fn flat_around(&self, area: Rect, holes: &[Rect]) -> bool {
        let Some([left, top, right, bottom]) = self.clip(area) else {
            return false;
        };
        let holes: Vec<[u32; 4]> = holes.iter().filter_map(|hole| self.clip(*hole)).collect();
        let mut first = None;
        let mut open = 0u64;
        for y in top..bottom {
            let on_row: Vec<&[u32; 4]> = holes
                .iter()
                .filter(|hole| hole[1] <= y && y < hole[3])
                .collect();
            for x in left..right {
                if on_row.iter().any(|hole| hole[0] <= x && x < hole[2]) {
                    continue;
                }
                let pixel = self.pixel(x, y);
                if *first.get_or_insert(pixel) != pixel {
                    return false;
                }
                open += 1;
            }
        }
        open * 6 >= u64::from(right - left) * u64::from(bottom - top)
    }

    /// One number for each tile of 32 by 32 pixels, to see where two pictures differ.
    pub fn tiles(&self) -> Vec<u64> {
        let columns = self.width.div_ceil(TILE) as usize;
        let rows = self.height.div_ceil(TILE) as usize;
        let mut tiles = vec![0xcbf2_9ce4_8422_2325u64; columns * rows];
        let width = self.width as usize;
        for (y, row) in self.bgra.chunks_exact(width * 4).enumerate() {
            let base = y / TILE as usize * columns;
            for (column, part) in row.chunks(TILE as usize * 4).enumerate() {
                let tile = &mut tiles[base + column];
                for pixel in part.as_chunks::<4>().0 {
                    let value = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], 0]);
                    *tile = (*tile ^ u64::from(value)).wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
        tiles
    }

    /// For a window that is laid over others: what one sees through stays
    /// open. That is said only by a window with layers, and by no other pixel
    /// than those that nobody has drawn.
    pub fn into_frame_over_others(mut self, hwnd: HWND) -> Result<Frame> {
        let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        let layered = style & WS_EX_LAYERED.0 != 0;
        let (mut key, mut alpha, mut flags) = Default::default();
        let known = layered
            && unsafe {
                GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut alpha), Some(&mut flags))
            }
            .is_ok();
        let unseen = known && flags.contains(LWA_ALPHA) && alpha == 0;
        let key = (known && flags.contains(LWA_COLORKEY)).then(|| {
            let [red, green, blue, _] = key.0.to_le_bytes();
            [blue, green, red]
        });
        // Otherwise each pixel has its own. Most windows leave it at nothing.
        let own = layered && !known && self.bgra.iter().skip(3).step_by(4).any(|&part| part > 0);
        for pixel in self.bgra.as_chunks_mut::<4>().0 {
            let colour = [pixel[0], pixel[1], pixel[2]];
            if unseen || colour == UNDRAWN || Some(colour) == key {
                *pixel = [0; 4];
            } else if !own {
                pixel[3] = 255;
            } else if pixel[3] > 0 {
                // Windows keeps the colours times the alpha.
                let alpha = u32::from(pixel[3]);
                for part in &mut pixel[..3] {
                    *part = (u32::from(*part) * 255 / alpha).min(255) as u8;
                }
            }
        }
        Frame::from_bgra(self.width, self.height, [self.dpi; 2], self.bgra)
    }

    pub fn into_frame(mut self) -> Result<Frame> {
        for pixel in self.bgra.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        Frame::from_bgra(self.width, self.height, [self.dpi; 2], self.bgra)
    }
}

/// What a process draws with, if that is something that goes past
/// `PrintWindow` on a desktop that is not shown. Reads the list of its DLLs.
pub fn renderer(pid: u32) -> Option<&'static str> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32EnumProcessModules(
            process: HANDLE,
            modules: *mut HMODULE,
            bytes: u32,
            needed: *mut u32,
        ) -> i32;
        fn K32GetModuleBaseNameW(
            process: HANDLE,
            module: HMODULE,
            name: *mut u16,
            length: u32,
        ) -> u32;
    }
    let access = PROCESS_QUERY_INFORMATION | PROCESS_VM_READ;
    let process = unsafe { OpenProcess(access, false, pid) }.ok()?;
    let mut modules = vec![HMODULE::default(); 1024];
    let mut needed = 0;
    let mut found = None;
    unsafe {
        let bytes = size_of_val(modules.as_slice()) as u32;
        if K32EnumProcessModules(process, modules.as_mut_ptr(), bytes, &mut needed) != 0 {
            let count = (needed as usize / size_of::<HMODULE>()).min(modules.len());
            for &module in &modules[..count] {
                let mut name = [0u16; 64];
                let length = K32GetModuleBaseNameW(process, module, name.as_mut_ptr(), 64);
                let name = String::from_utf16_lossy(&name[..length as usize]).to_lowercase();
                // Other graphics DLLs say nothing: Windows loads them into
                // every app that has a window.
                if name.starts_with("wpfgfx") {
                    found = Some("WPF");
                } else if name == "d2d1.dll" && found.is_none() {
                    found = Some("Direct2D");
                }
            }
        }
        let _ = CloseHandle(process);
    }
    found
}

/// The area that tiles `changed` (indexes into [`Raw::tiles`]) cover.
pub fn tile_bounds(changed: &[usize], width: u32) -> Option<Rect> {
    let columns = width.div_ceil(TILE) as usize;
    let column = |tile: &usize| (tile % columns) as u32;
    let row = |tile: &usize| (tile / columns) as u32;
    let left = changed.iter().map(column).min()?;
    let right = changed.iter().map(column).max()?;
    let top = changed.iter().map(row).min()?;
    let bottom = changed.iter().map(row).max()?;
    Some(Rect::new(
        (left * TILE) as i32,
        (top * TILE) as i32,
        (right - left + 1) * TILE,
        (bottom - top + 1) * TILE,
    ))
}

/// What is wrong with a picture, judged by the picture alone and by what
/// the app says it shows. `texts` are the bounds of controls with visible
/// text, in the picture's pixels.
pub fn judge(raw: &Raw, client: Option<Rect>, texts: &[Rect]) -> Trust {
    let whole = Rect::new(0, 0, raw.width, raw.height);
    if !raw.printed || raw.undrawn(whole) > 0.98 {
        return Trust::Blank;
    }
    let client = client.filter(|client| client.width > 0 && client.height > 0);
    let content = client.unwrap_or(whole);
    let missing = raw.undrawn(content);
    if missing > 0.98 {
        return if texts.is_empty() || client.is_none() {
            Trust::Blank
        } else {
            Trust::Partial("only the window's frame was drawn. Its content is missing".into())
        };
    }
    if missing > 0.005 {
        return Trust::Partial(format!(
            "{:.0}% of the window's content was not drawn",
            (missing * 100.0).max(1.0)
        ));
    }
    if raw.flat(content) && (client.is_some() || raw.flat(whole)) {
        return Trust::Blank;
    }
    // Text that the app says is there must have left some mark.
    let checked: Vec<_> = texts
        .iter()
        .filter(|text| text.width >= 4 && text.height >= 4 && raw.clip(**text).is_some())
        .collect();
    let empty = checked.iter().filter(|text| raw.flat(***text)).count();
    if empty > 0 && empty * 2 >= checked.len() {
        return Trust::Partial(format!(
            "{empty} of {} controls with text show none in the picture",
            checked.len()
        ));
    }
    Trust::Good
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(width: u32, height: u32, colour: [u8; 3]) -> Raw {
        let pixel = [colour[0], colour[1], colour[2], 0];
        Raw {
            width,
            height,
            dpi: 96.0,
            bgra: pixel.repeat((width * height) as usize),
            printed: true,
        }
    }

    fn fill(raw: &mut Raw, area: Rect, colour: [u8; 3]) {
        for y in area.y as u32..area.y as u32 + area.height {
            for x in area.x as u32..area.x as u32 + area.width {
                let at = ((y * raw.width + x) * 4) as usize;
                raw.bgra[at..at + 3].copy_from_slice(&colour);
            }
        }
    }

    const CLIENT: Rect = Rect::new(8, 30, 184, 162);
    const TEXT: Rect = Rect::new(20, 40, 60, 16);

    /// A frame around a client area with some text in it.
    fn drawn() -> Raw {
        let mut raw = raw(200, 200, [200, 120, 40]);
        fill(&mut raw, CLIENT, [255, 255, 255]);
        fill(&mut raw, Rect::new(24, 44, 30, 8), [0, 0, 0]);
        raw
    }

    #[test]
    fn a_drawn_window_is_good() {
        assert_eq!(judge(&drawn(), Some(CLIENT), &[TEXT]), Trust::Good);
        assert_eq!(judge(&drawn(), None, &[]), Trust::Good);
    }

    #[test]
    fn nothing_drawn_or_one_colour_is_blank() {
        assert_eq!(
            judge(&raw(200, 200, UNDRAWN), Some(CLIENT), &[]),
            Trust::Blank
        );
        let mut refused = drawn();
        refused.printed = false;
        assert_eq!(judge(&refused, Some(CLIENT), &[TEXT]), Trust::Blank);
        // A frame around a client area of one colour.
        let mut flat = drawn();
        fill(&mut flat, CLIENT, [0, 0, 0]);
        assert_eq!(judge(&flat, Some(CLIENT), &[]), Trust::Blank);
        assert_eq!(judge(&raw(64, 64, [9, 9, 9]), None, &[]), Trust::Blank);
    }

    #[test]
    fn a_frame_without_content_and_holes_are_partial() {
        let mut frame_only = drawn();
        fill(&mut frame_only, CLIENT, UNDRAWN);
        let Trust::Partial(reason) = judge(&frame_only, Some(CLIENT), &[TEXT]) else {
            panic!("expected a partial picture");
        };
        assert!(reason.contains("content is missing"), "{reason}");

        let mut hole = drawn();
        fill(&mut hole, Rect::new(100, 100, 60, 60), UNDRAWN);
        let Trust::Partial(reason) = judge(&hole, Some(CLIENT), &[TEXT]) else {
            panic!("expected a partial picture");
        };
        assert!(reason.contains("12%"), "{reason}");
    }

    #[test]
    fn text_the_app_reports_but_the_picture_lacks_is_partial() {
        let mut raw = drawn();
        // Something else is drawn, so the picture is not blank.
        fill(&mut raw, Rect::new(100, 100, 20, 20), [0, 0, 255]);
        fill(&mut raw, TEXT, [255, 255, 255]);
        let Trust::Partial(reason) = judge(&raw, Some(CLIENT), &[TEXT]) else {
            panic!("expected a partial picture");
        };
        assert!(reason.contains("1 of 1"), "{reason}");
        // Text outside the picture says nothing about it.
        let outside = Rect::new(500, 500, 60, 16);
        assert_eq!(judge(&drawn(), Some(CLIENT), &[TEXT, outside]), Trust::Good);
    }

    #[test]
    fn one_colour_around_the_native_controls_is_seen() {
        let mut raw = drawn();
        fill(&mut raw, CLIENT, [255, 255, 255]);
        // A button with a window of its own, drawn by Windows.
        let button = Rect::new(20, 40, 60, 20);
        fill(&mut raw, button, [90, 90, 90]);
        assert!(raw.flat_around(CLIENT, &[button]));
        assert!(!raw.flat_around(CLIENT, &[]));
        // Something the app drew itself.
        fill(&mut raw, Rect::new(120, 120, 5, 5), [0, 0, 255]);
        assert!(!raw.flat_around(CLIENT, &[button]));
        // Nothing is left to judge when the controls cover it all, or all
        // but a rim, as the one window of a terminal does.
        assert!(!raw.flat_around(CLIENT, &[CLIENT]));
        let mut raw = drawn();
        fill(&mut raw, CLIENT, [255, 255, 255]);
        let nearly = Rect::new(
            CLIENT.x + 2,
            CLIENT.y + 2,
            CLIENT.width - 4,
            CLIENT.height - 4,
        );
        fill(&mut raw, nearly, [12, 12, 12]);
        assert!(!raw.flat_around(CLIENT, &[nearly]));
    }

    #[test]
    fn an_editor_without_its_text_is_plain() {
        let editor = Rect::new(10, 30, 180, 120);
        let mut raw = raw(200, 160, [255, 255, 255]);
        // A line down the margin, a caret, and a scroll bar with its thumb.
        fill(&mut raw, Rect::new(40, 30, 1, 120), [200, 200, 200]);
        fill(&mut raw, Rect::new(44, 34, 1, 16), [0, 0, 0]);
        fill(&mut raw, Rect::new(175, 60, 12, 30), [120, 120, 120]);
        assert!(raw.plain(editor));
        // A word.
        for letter in 0..4 {
            fill(&mut raw, Rect::new(50 + letter * 8, 36, 5, 10), [0, 0, 0]);
        }
        assert!(!raw.plain(editor));
        assert!(!raw.plain(Rect::new(10, 30, 30, 30)));
    }

    #[test]
    fn the_same_area_in_two_pictures() {
        let before = drawn();
        let mut after = drawn();
        assert!(before.same_in(&after, TEXT));
        fill(&mut after, Rect::new(30, 46, 2, 2), [255, 0, 0]);
        assert!(!before.same_in(&after, TEXT));
        assert!(before.same_in(&after, Rect::new(100, 100, 20, 20)));
        assert!(!before.same_in(&raw(100, 100, [0, 0, 0]), TEXT));
    }

    #[test]
    fn the_renderer_is_read_from_the_dlls_of_a_process() {
        // This program holds the Direct2D test app, and cmd.exe draws nothing.
        assert_eq!(renderer(std::process::id()), Some("Direct2D"));
        let mut plain = std::process::Command::new("cmd.exe")
            .args(["/c", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let found = renderer(plain.id());
        plain.kill().unwrap();
        plain.wait().unwrap();
        assert_eq!(found, None);
    }

    #[test]
    fn tiles_tell_where_two_pictures_differ() {
        let (before, mut after) = (drawn(), drawn());
        fill(&mut after, Rect::new(70, 70, 4, 4), [1, 2, 3]);
        let (before, after) = (before.tiles(), after.tiles());
        let changed: Vec<_> = (0..before.len())
            .filter(|&tile| before[tile] != after[tile])
            .collect();
        assert_eq!(changed, [2 * 7 + 2]);
        assert_eq!(tile_bounds(&changed, 200), Some(Rect::new(64, 64, 32, 32)));
    }
}
