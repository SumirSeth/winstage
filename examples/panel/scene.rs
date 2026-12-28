use std::{ffi::c_void, time::Instant};

use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
        },
    },
    core::{Interface, w},
};
use winstage::{Control, Probe, Rect, Result, json};

/// The first two are buttons, and those after the text box are workspaces.
pub const QUERY: usize = 2;
const FIRST: usize = 3;
pub const CONTROLS: [(&str, &str, &str, Rect); 6] = [
    ("theme", "button", "Change theme", at(280, 24, 72, 32)),
    ("reset", "button", "Reset", at(358, 24, 60, 32)),
    ("query", "textbox", "Workspace note", at(22, 102, 396, 42)),
    ("work", "listitem", "Work", at(22, 188, 396, 48)),
    ("personal", "listitem", "Personal", at(22, 242, 396, 48)),
    ("archive", "listitem", "Archive", at(22, 296, 396, 48)),
];

const fn at(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect::new(x, y, width, height)
}

pub struct Scene<'a> {
    pub probe: Option<&'a Probe>,
    target: ID2D1HwndRenderTarget,
    text_format: IDWriteTextFormat,
    title_format: IDWriteTextFormat,
    pub opened: Instant,
    pub focus: Option<usize>,
    pub pressed: Option<usize>,
    pub hover: Option<usize>,
    dark: bool,
    selected: usize,
    note: String,
    frames: usize,
    fault: Option<usize>,
}

impl<'a> Scene<'a> {
    pub fn new(hwnd: HWND, probe: Option<&'a Probe>, gdi: bool) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let usage = match gdi {
                true => D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
                false => D2D1_RENDER_TARGET_USAGE_NONE,
            };
            let properties = D2D1_RENDER_TARGET_PROPERTIES {
                usage,
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: pixels(392, 280),
                ..Default::default()
            };
            let target = factory.CreateHwndRenderTarget(&properties, &window)?;
            let text: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |size, weight| {
                let (style, stretch) = (DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL);
                let (font, language) = (w!("Segoe UI"), w!("en-US"));
                text.CreateTextFormat(font, None, weight, style, stretch, size, language)
            };
            let text_format = format(15.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            text_format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            text_format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(Self {
                probe,
                target,
                text_format,
                title_format: format(30.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                opened: Instant::now(),
                focus: None,
                pressed: None,
                hover: None,
                dark: false,
                selected: FIRST,
                note: String::new(),
                frames: 0,
                fault: std::env::var("PANEL_FAULT")
                    .ok()
                    .and_then(|n| n.parse().ok()),
            })
        }
    }

    pub fn bounds(&self, index: usize) -> Rect {
        let mut rect = CONTROLS[index].3;
        let width = unsafe { self.target.GetPixelSize() }.width;
        if index < 2 {
            rect.x += width as i32 - 440;
        } else {
            rect.width = width.saturating_sub(44).max(24);
        }
        rect
    }

    pub fn controls(&self) -> Vec<Control> {
        CONTROLS
            .iter()
            .enumerate()
            .map(|(i, &(id, role, name, _))| {
                Control::new(id, role, name, self.bounds(i)).state(json!({
                    "hovered": self.hover == Some(i), "pressed": self.pressed == Some(i),
                    "focused": self.focus == Some(i), "selected": self.selected == i,
                    "dark": self.dark, "value": (i == QUERY).then_some(&self.note)
                }))
            })
            .collect()
    }

    pub fn activate(&mut self, index: usize) {
        match index {
            0 => self.dark = !self.dark,
            1 => {
                self.dark = false;
                self.note.clear();
                self.selected = FIRST;
            }
            FIRST.. => self.selected = index,
            _ => (),
        }
    }

    pub fn scroll(&mut self, delta: i16) {
        let selected = self.selected as i32 - i32::from(delta.signum());
        self.selected = selected.clamp(FIRST as i32, CONTROLS.len() as i32 - 1) as usize;
    }

    pub fn character(&mut self, character: char) {
        match character {
            '\u{8}' => drop(self.note.pop()),
            ' '.. => self.note.push(character),
            _ => (),
        }
    }

    pub fn resize(&self, size: u32) {
        let _ = unsafe { self.target.Resize(&pixels(size & 0xffff, size >> 16)) };
    }

    /// `hook` gets the render target when all is drawn, just before EndDraw.
    #[rustfmt::skip]
    pub fn draw(&mut self, hook: impl FnOnce(*mut c_void)) -> Result<()> {
        let [bg, card, line, fg, dim, accent, tinted] = if self.dark {
            [0x192124, 0x263236, 0x44555a, 0xf0f6f4, 0xb5c5c4, 0x82dcc3, 0x304f49]
        } else {
            [0xf4f7f2, 0xffffff, 0xcfdcd6, 0x1b3332, 0x506966, 0x0b6856, 0xe0f1e9]
        };
        unsafe {
            let rt = &self.target;
            let brush = rt.CreateSolidColorBrush(&color(fg), None)?;
            let fill = |r, rgb| {
                brush.SetColor(&color(rgb));
                let shape = D2D1_ROUNDED_RECT { rect: edges(r), radiusX: 8.0, radiusY: 8.0 };
                rt.FillRoundedRectangle(&shape, &brush);
            };
            let text = |word: &str, r, rgb, format: &IDWriteTextFormat| {
                brush.SetColor(&color(rgb));
                let word: Vec<_> = word.encode_utf16().collect();
                let (options, mode) = (D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                rt.DrawText(&word, format, &edges(r), &brush, options, mode);
            };
            rt.BeginDraw();
            rt.Clear(Some(&color(bg)));
            text("Quick panel", at(22, 17, 250, 48), fg, &self.title_format);
            let label = |word, r, rgb| text(word, r, rgb, &self.text_format);
            label("Workspace note", at(22, 76, 350, 24), dim);
            label("Workspaces", at(22, 158, 350, 25), dim);
            for (i, &(_, _, name, _)) in CONTROLS.iter().enumerate() {
                let r = self.bounds(i);
                let selected = i == self.selected;
                fill(r, if selected || self.focus == Some(i) { accent } else { line });
                let edge: u32 = if selected { 2 } else { 1 };
                let marked = selected || self.hover == Some(i) || self.pressed == Some(i);
                let inside = at(r.x + edge as i32, r.y + edge as i32, r.width - edge * 2, r.height - edge * 2);
                fill(inside, if marked { tinted } else { card });
                let copy = match i {
                    0 if self.dark => "Light",
                    0 => "Dark",
                    QUERY if self.note.is_empty() => "Add a note…",
                    QUERY => &self.note,
                    _ => name,
                };
                let empty = i == QUERY && self.note.is_empty();
                let ink = if selected { accent } else if empty { dim } else { fg };
                label(copy, at(r.x + 10, r.y, r.width - 20, r.height), ink);
                if selected {
                    label("✓", at(r.x + r.width as i32 - 34, r.y, 20, r.height), accent);
                }
            }
            label("↑  ↓  Change workspace", at(22, 351, 240, 26), dim);
            self.frames += 1;
            if Some(self.frames) == self.fault {
                fill(at(32, 61, 300, 40), 0xe34b63);
            }
            hook(rt.as_raw());
            rt.EndDraw(None, None)?;
        }
        Ok(())
    }
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    let [_, r, g, b] = rgb.to_be_bytes().map(|channel| f32::from(channel) / 255.0);
    D2D1_COLOR_F { r, g, b, a: 1.0 }
}

fn pixels(width: u32, height: u32) -> D2D_SIZE_U {
    D2D_SIZE_U { width, height }
}

fn edges(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x as f32,
        top: r.y as f32,
        right: r.x as f32 + r.width as f32,
        bottom: r.y as f32 + r.height as f32,
    }
}
