//! Cutting frames, comparing them, and laying them out in one picture.

use windows::{
    Win32::Graphics::Gdi::*,
    core::{PCWSTR, w},
};
use winstage::{Frame, Placement, Result};

/// An area on screen in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl Area {
    pub fn new(x: i64, y: i64, width: i64, height: i64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn of(size: [u32; 2], placement: Placement) -> Self {
        Self::new(
            placement.x.into(),
            placement.y.into(),
            size[0].into(),
            size[1].into(),
        )
    }

    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self::new(
            x,
            y,
            (self.x + self.width).max(other.x + other.width) - x,
            (self.y + self.height).max(other.y + other.height) - y,
        )
    }

    pub fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        Self::new(
            x,
            y,
            ((self.x + self.width).min(other.x + other.width) - x).max(0),
            ((self.y + self.height).min(other.y + other.height) - y).max(0),
        )
    }

    /// Room around the area so it can be recognized, without leaving `limit`.
    pub fn with_context(self, limit: Self) -> Self {
        let side = |start: i64, length: i64, least: i64| {
            let margin = (length / 2).clamp(12, 48).max((least - length + 1) / 2);
            (start - margin, length + 2 * margin)
        };
        let (x, width) = side(self.x, self.width, 96);
        let (y, height) = side(self.y, self.height, 64);
        Self::new(x, y, width, height).intersect(limit)
    }

    pub fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "x": self.x, "y": self.y, "width": self.width, "height": self.height
        })
    }
}

/// Top-down BGRA8 pixels with straight alpha.
#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

const EMPTY: [u8; 4] = [0; 4];
const MARK: [u8; 3] = [0xff, 0x3d, 0x71];

impl Image {
    fn filled(width: u32, height: u32, color: [u8; 4]) -> Self {
        Self {
            width,
            height,
            bgra: color.repeat(width as usize * height as usize),
        }
    }

    /// The part of a frame inside `area`. Outside the window it stays transparent.
    pub fn cut(frame: &Frame, placement: Placement, area: Area) -> Self {
        let mut image = Self::filled(area.width as u32, area.height as u32, EMPTY);
        let shared = Area::of(frame.size(), placement).intersect(area);
        let stride = frame.size()[0] as usize * 4;
        for y in 0..shared.height {
            let from = (shared.y + y - i64::from(placement.y)) as usize * stride
                + (shared.x - i64::from(placement.x)) as usize * 4;
            let to = image.offset((shared.x - area.x) as u32, (shared.y + y - area.y) as u32);
            let bytes = shared.width as usize * 4;
            image.bgra[to..to + bytes].copy_from_slice(&frame.bgra()[from..from + bytes]);
        }
        image
    }

    /// Colors the pixels of `during` that differ from both neighbours, inside
    /// `mark` only: around it, ordinary motion differs too.
    pub fn difference([before, during, after]: [&Self; 3], mark: Area, tolerance: u8) -> Self {
        let mut image = during.clone();
        let width = i64::from(image.width);
        let neighbours = before
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .zip(after.bgra.as_chunks::<4>().0);
        let pixels = image.bgra.as_chunks_mut::<4>().0.iter_mut();
        for (index, (pixel, (before, after))) in pixels.zip(neighbours).enumerate() {
            let (x, y) = (index as i64 % width, index as i64 / width);
            let inside = (mark.x..mark.x + mark.width).contains(&x)
                && (mark.y..mark.y + mark.height).contains(&y);
            let [b, g, r, a] = pixel.map(u32::from);
            let gray = (r * 54 + g * 183 + b * 19) / 256;
            *pixel = if inside
                && differs(pixel, before, tolerance)
                && differs(pixel, after, tolerance)
            {
                // Some of the shape shows through the color.
                let [r, g, b] = MARK.map(|part| ((u32::from(part) * 4 + gray) / 5) as u8);
                [b, g, r, 255]
            } else {
                let faint = (gray / 4 + 88) as u8;
                [faint, faint, faint, a as u8]
            };
        }
        image
    }

    fn offset(&self, x: u32, y: u32) -> usize {
        (y as usize * self.width as usize + x as usize) * 4
    }

    /// Whole-number enlargement keeps pixels sharp. Shrinking averages them.
    pub fn scaled(&self, scale: f64) -> Self {
        let size = |length: u32| ((f64::from(length) * scale).round() as u32).max(1);
        let (width, height) = (size(self.width), size(self.height));
        if (width, height) == (self.width, self.height) {
            return self.clone();
        }
        let mut image = Self::filled(width, height, EMPTY);
        let span = |at: u32, length: u32, from: u32| {
            let start = u64::from(at) * u64::from(from) / u64::from(length);
            let end = u64::from(at + 1) * u64::from(from) / u64::from(length);
            start as u32..(end as u32).max(start as u32 + 1).min(from)
        };
        for y in 0..height {
            for x in 0..width {
                let (mut sum, mut alpha, mut count) = ([0u64; 3], 0u64, 0u64);
                for from_y in span(y, height, self.height) {
                    for from_x in span(x, width, self.width) {
                        let at = self.offset(from_x, from_y);
                        let a = u64::from(self.bgra[at + 3]);
                        for (sum, value) in sum.iter_mut().zip(&self.bgra[at..at + 3]) {
                            *sum += u64::from(*value) * a;
                        }
                        alpha += a;
                        count += 1;
                    }
                }
                let to = image.offset(x, y);
                if let Some(average) = alpha.checked_div(count).filter(|_| alpha > 0) {
                    for (value, sum) in image.bgra[to..to + 3].iter_mut().zip(sum) {
                        *value = (sum / alpha) as u8;
                    }
                    image.bgra[to + 3] = average as u8;
                }
            }
        }
        image
    }

    pub fn png(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        let mut rgba = self.bgra.clone();
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        writer.write_image_data(&rgba)?;
        writer.finish()?;
        Ok(bytes)
    }

    fn blend(&mut self, x: i64, y: i64, [r, g, b]: [u8; 3], alpha: u8) {
        if x < 0 || y < 0 || x >= self.width.into() || y >= self.height.into() {
            return;
        }
        let at = self.offset(x as u32, y as u32);
        for (under, over) in self.bgra[at..at + 3].iter_mut().zip([b, g, r]) {
            let mix =
                u32::from(*under) * u32::from(255 - alpha) + u32::from(over) * u32::from(alpha);
            *under = ((mix + 127) / 255) as u8;
        }
    }

    /// Transparent parts show as a checkerboard.
    fn draw(&mut self, image: &Self, left: i64, top: i64) {
        for y in 0..image.height {
            for x in 0..image.width {
                let shade = if (x / 8 + y / 8) % 2 == 0 { 0x5a } else { 0x4c };
                let (to_x, to_y) = (left + i64::from(x), top + i64::from(y));
                self.blend(to_x, to_y, [shade; 3], 255);
                let at = image.offset(x, y);
                let [b, g, r, a] = image.bgra.as_chunks::<4>().0[at / 4];
                self.blend(to_x, to_y, [r, g, b], a);
            }
        }
    }

    /// A two pixel frame just outside `area`.
    fn outline(&mut self, area: Area, color: [u8; 3]) {
        let (left, top) = (area.x - 3, area.y - 3);
        let (right, bottom) = (area.x + area.width + 2, area.y + area.height + 2);
        for y in top..=bottom {
            for x in left..=right {
                if x < left + 2 || x > right - 2 || y < top + 2 || y > bottom - 2 {
                    self.blend(x, y, color, 255);
                }
            }
        }
    }

    /// Writes one line and cuts it off after `width` pixels.
    fn write(&mut self, text: &str, x: i64, y: i64, width: u32, color: [u8; 3]) -> Result<()> {
        let mask = text_mask(text, width)?;
        for mask_y in 0..mask.height {
            for mask_x in 0..mask.width {
                let alpha = mask.bgra[mask.offset(mask_x, mask_y) + 1];
                self.blend(x + i64::from(mask_x), y + i64::from(mask_y), color, alpha);
            }
        }
        Ok(())
    }
}

fn differs(first: &[u8; 4], second: &[u8; 4], tolerance: u8) -> bool {
    first
        .iter()
        .zip(second)
        .any(|(a, b)| a.abs_diff(*b) > tolerance)
}

/// What changed between two frames where they sat on screen.
pub fn changed(
    first: (&Frame, Placement),
    second: (&Frame, Placement),
    tolerance: u8,
) -> (usize, Option<Area>) {
    let all = Area::of(first.0.size(), first.1).union(Area::of(second.0.size(), second.1));
    let row = |(frame, placement): (&Frame, Placement), y: i64| {
        Image::cut(frame, placement, Area::new(all.x, y, all.width, 1)).bgra
    };
    let mut pixels = 0;
    let mut area: Option<Area> = None;
    for y in all.y..all.y + all.height {
        let (a, b) = (row(first, y), row(second, y));
        if a == b {
            continue;
        }
        for (x, (a, b)) in a
            .as_chunks::<4>()
            .0
            .iter()
            .zip(b.as_chunks::<4>().0)
            .enumerate()
        {
            if differs(a, b, tolerance) {
                pixels += 1;
                let here = Area::new(all.x + x as i64, y, 1, 1);
                area = Some(area.map_or(here, |area| area.union(here)));
            }
        }
    }
    (pixels, area)
}

/// One frame in a strip, with up to two lines above it.
pub struct Panel {
    pub title: String,
    pub detail: String,
    pub image: Image,
    /// Marked, relative to the image.
    pub mark: Option<Area>,
}

const TEXT_HEIGHT: i32 = 18;
const LINE: i64 = 21;
const GAP: i64 = 16;
const HEAD: i64 = GAP + LINE;
const CAPTION: i64 = 2 * LINE + 6;
/// Models shrink what is larger.
const MAX_SIDE: i64 = 1500;

struct Layout {
    columns: i64,
    scale: f64,
    cell: [i64; 2],
    size: [u32; 2],
}

/// Fits `count` panels of one size, as large as they can be.
fn layout(count: i64, width: i64, height: i64) -> Layout {
    let rows = |columns: i64| (count + columns - 1) / columns;
    let scale = |columns: i64| {
        let across = (MAX_SIDE - GAP * (columns + 1)) as f64 / (columns * width) as f64;
        let down = (MAX_SIDE - HEAD - rows(columns) * (CAPTION + GAP) - GAP) as f64
            / (rows(columns) * height) as f64;
        let scale = across.min(down).min(8.0);
        if scale >= 1.0 {
            scale.floor()
        } else {
            scale.max(0.05)
        }
    };
    // The largest scale wins, then the fewest rows.
    let columns = (1..=count.clamp(1, 8))
        .max_by(|&a, &b| scale(a).total_cmp(&scale(b)).then(a.cmp(&b)))
        .unwrap_or(1);
    let scale = scale(columns);
    let cell = [
        ((width as f64 * scale).round() as i64).max(170),
        (height as f64 * scale).round() as i64 + CAPTION,
    ];
    Layout {
        columns,
        scale,
        cell,
        size: [
            (GAP + columns * (cell[0] + GAP)) as u32,
            (HEAD + GAP + rows(columns) * (cell[1] + GAP)) as u32,
        ],
    }
}

/// Lays panels out so the picture stays readable for a model that shrinks
/// large images. Returns the scale used.
pub fn strip(heading: &str, panels: &[Panel]) -> Result<(Image, f64)> {
    let (width, height) = panels.iter().fold((1, 1), |(width, height), panel| {
        (
            width.max(i64::from(panel.image.width)),
            height.max(i64::from(panel.image.height)),
        )
    });
    let Layout {
        columns,
        scale,
        cell: [cell_width, cell_height],
        size,
    } = layout(panels.len() as i64, width, height);
    let mut canvas = Image::filled(size[0], size[1], [0x24, 0x21, 0x20, 255]);
    let (light, soft) = ([0xf2; 3], [0xb4; 3]);
    let full = canvas.width - 2 * GAP as u32;
    canvas.write(heading, GAP, GAP - 2, full, light)?;
    for (index, panel) in panels.iter().enumerate() {
        let index = index as i64;
        let x = GAP + index % columns * (cell_width + GAP);
        let y = HEAD + GAP + index / columns * (cell_height + GAP);
        canvas.write(&panel.title, x, y, cell_width as u32, light)?;
        canvas.write(&panel.detail, x, y + LINE, cell_width as u32, soft)?;
        canvas.draw(&panel.image.scaled(scale), x, y + CAPTION);
        if let Some(mark) = panel.mark {
            let at = |value: i64| (value as f64 * scale).round() as i64;
            canvas.outline(
                Area::new(
                    x + at(mark.x),
                    y + CAPTION + at(mark.y),
                    at(mark.width),
                    at(mark.height),
                ),
                MARK,
            );
        }
    }
    Ok((canvas, scale))
}

/// Pictures of different sizes with a title each, at one scale, on as few
/// sheets as keep them readable. They stay in order, and one with `starts_row`
/// begins a new row.
pub fn sheets(pictures: &[(String, bool, Image)]) -> Result<Vec<Image>> {
    let sizes: Vec<_> = pictures
        .iter()
        .map(|(_, starts_row, image)| ([image.width, image.height].map(i64::from), *starts_row))
        .collect();
    let (scale, places) = pack(&sizes);
    let count = places.iter().map(|place| place.0 + 1).max().unwrap_or(0);
    let mut sheets = Vec::new();
    for sheet in 0..count {
        let here = || {
            places
                .iter()
                .zip(pictures)
                .filter(|(place, _)| place.0 == sheet)
        };
        let images: Vec<_> = here()
            .map(|((_, x, y), (title, _, image))| {
                let fits = scale.min((MAX_SIDE - 2 * GAP) as f64 / f64::from(image.width));
                let room = (MAX_SIDE - 2 * GAP - LINE) as f64 / f64::from(image.height);
                (*x, *y, title, image.scaled(fits.min(room)))
            })
            .collect();
        let (mut width, mut height) = (0, 0);
        for (x, y, _, image) in &images {
            width = width.max(x + i64::from(image.width).max(LEAST_TITLE) + GAP);
            height = height.max(y + LINE + i64::from(image.height) + GAP);
        }
        let mut canvas = Image::filled(width as u32, height as u32, [0x24, 0x21, 0x20, 255]);
        for (x, y, title, image) in images {
            let room = image.width.max(LEAST_TITLE as u32);
            canvas.write(title, x, y - 2, room, [0xf2; 3])?;
            canvas.draw(&image, x, y + LINE);
        }
        sheets.push(canvas);
    }
    Ok(sheets)
}

/// Below this, the text in a window cannot be read any more.
const LEAST_SCALE: f64 = 0.6;
const LEAST_TITLE: i64 = 120;

/// The scale, and for each picture its sheet and where on it its title starts.
fn pack(sizes: &[([i64; 2], bool)]) -> (f64, Vec<(usize, i64, i64)>) {
    let at = |scale: f64| {
        let (mut sheet, mut x, mut y, mut row) = (0, GAP, GAP, 0);
        let mut places = Vec::new();
        for (index, ([width, height], starts_row)) in sizes.iter().enumerate() {
            let side = |side: &i64| (*side as f64 * scale).ceil() as i64;
            let width = side(width).max(LEAST_TITLE);
            let height = side(height) + LINE;
            if index > 0 && (*starts_row || x + width + GAP > MAX_SIDE) {
                (x, y, row) = (GAP, y + row + GAP, 0);
            }
            if y > GAP && y + height.max(row) + GAP > MAX_SIDE {
                (sheet, x, y, row) = (sheet + 1, GAP, GAP, 0);
            }
            places.push((sheet, x, y));
            x += width + GAP;
            row = row.max(height);
        }
        (sheet, places)
    };
    let mut scale = 1.0;
    loop {
        let (last, places) = at(scale);
        let fits = sizes.iter().all(|([width, height], _)| {
            *width as f64 * scale <= (MAX_SIDE - 2 * GAP) as f64
                && *height as f64 * scale <= (MAX_SIDE - 2 * GAP - LINE) as f64
        });
        if (last == 0 && fits) || scale <= LEAST_SCALE {
            return (scale, places);
        }
        scale = (scale - 0.05_f64).max(LEAST_SCALE);
    }
}

fn text_mask(text: &str, width: u32) -> Result<Image> {
    let size = [width.max(1), LINE as u32];
    draw_text(
        text,
        size,
        TEXT_HEIGHT - 3,
        ANTIALIASED_QUALITY,
        w!("Segoe UI"),
    )
}

/// Text drawn by GDI in memory, white on black.
pub fn draw_text(
    text: &str,
    size: [u32; 2],
    height: i32,
    quality: FONT_QUALITY,
    font: PCWSTR,
) -> Result<Image> {
    let units: Vec<u16> = text.encode_utf16().take(500).collect();
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size[0] as i32,
            biHeight: -(size[1] as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return Err("cannot create a drawing context".into());
        }
        let mut bits = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) => bitmap,
            Err(error) => {
                let _ = DeleteDC(dc);
                return Err(error.into());
            }
        };
        let font = CreateFontW(
            -height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            quality,
            0,
            font,
        );
        let old_bitmap = SelectObject(dc, bitmap.into());
        let old_font = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00ff_ffff));
        let _ = TextOutW(dc, 0, 0, &units);
        let _ = GdiFlush();
        let bytes = size[0] as usize * size[1] as usize * 4;
        let bgra = std::slice::from_raw_parts(bits.cast::<u8>(), bytes).to_vec();
        SelectObject(dc, old_font);
        SelectObject(dc, old_bitmap);
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        Ok(Image {
            width: size[0],
            height: size[1],
            bgra,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32, color: [u8; 4]) -> Frame {
        Frame::from_bgra(
            width,
            height,
            [96.0; 2],
            color.repeat((width * height) as usize),
        )
        .unwrap()
    }

    fn at(x: i32, y: i32) -> Placement {
        Placement {
            window: 1,
            x,
            y,
            visible: true,
        }
    }

    #[test]
    fn cuts_where_the_window_sat() {
        let frame = frame(2, 2, [1, 2, 3, 255]);
        let image = Image::cut(&frame, at(-1, 5), Area::new(-2, 4, 3, 3));
        let filled: Vec<_> = image
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[3] == 255)
            .collect();
        assert_eq!(
            filled,
            [false, false, false, false, true, true, false, true, true]
        );
    }

    #[test]
    fn a_moved_window_changes_only_its_edges() {
        let frame = frame(4, 4, [9, 9, 9, 255]);
        let (pixels, area) = changed((&frame, at(0, 0)), (&frame, at(1, 0)), 0);
        assert_eq!(pixels, 8);
        assert_eq!(area, Some(Area::new(0, 0, 5, 4)));
        assert_eq!(
            changed((&frame, at(3, 3)), (&frame, at(3, 3)), 0),
            (0, None)
        );
    }

    #[test]
    fn difference_colors_what_came_and_went() {
        let image = |red| Image::filled(1, 1, [0, 0, red, 255]);
        let colored = |before, during, after, mark| {
            let images = [&image(before), &image(during), &image(after)];
            let pixel = Image::difference(images, mark, 2).bgra;
            pixel[2] > pixel[1]
        };
        let (here, elsewhere) = (Area::new(0, 0, 1, 1), Area::new(1, 0, 1, 1));
        assert!(colored(0, 255, 0, here));
        assert!(!colored(0, 255, 255, here), "it stayed");
        assert!(!colored(0, 255, 0, elsewhere));
    }

    #[test]
    fn scaling_averages_down_and_repeats_up() {
        let mut image = Image::filled(2, 1, [0, 0, 0, 255]);
        image.bgra[..3].fill(200);
        assert_eq!(image.scaled(0.5).bgra, [100, 100, 100, 255]);
        let large = image.scaled(2.0);
        assert_eq!((large.width, large.height), (4, 2));
        assert_eq!(large.bgra[4..12], [200, 200, 200, 255, 0, 0, 0, 255]);
    }

    #[test]
    fn sheets_hold_every_picture_at_a_size_that_can_be_read() {
        let one = |width, height, starts_row| ([width, height], starts_row);
        let six = [
            one(427, 480, true),
            one(640, 480, false),
            one(960, 720, false),
            one(427, 480, true),
            one(640, 480, false),
            one(960, 720, false),
        ];
        let (scale, places) = pack(&six);
        assert!(scale > LEAST_SCALE && places.iter().all(|place| place.0 == 0));
        assert!(places[2].2 < places[3].2 && places[3].1 == GAP);
        // Too much for one.
        let (scale, places) = pack(&[one(1900, 1000, false); 5]);
        assert_eq!(scale, LEAST_SCALE);
        assert_eq!(
            places.iter().map(|place| place.0).collect::<Vec<_>>(),
            [0, 0, 1, 1, 2]
        );
        let image = |width, height| Image::filled(width, height, [1, 2, 3, 255]);
        let made = sheets(&[
            ("small".into(), true, image(20, 10)),
            ("huge".into(), false, image(4000, 3000)),
        ])
        .unwrap();
        for sheet in &made {
            assert!(i64::from(sheet.width.max(sheet.height)) <= MAX_SIDE);
        }
    }

    #[test]
    fn strips_stay_small_enough_to_read() {
        for (count, width, height) in [
            (5, 1920, 400),
            (5, 20, 20),
            (3, 400, 1600),
            (40, 800, 600),
            (1, 3840, 2160),
        ] {
            let layout = layout(count, width, height);
            assert!(
                layout.size.iter().all(|&side| side <= 1700),
                "{width}x{height}"
            );
            assert!(layout.scale > 0.05 && layout.scale <= 8.0);
        }
        // Wide frames go below each other, where they are largest.
        assert_eq!(layout(3, 1600, 200).columns, 1);
        assert_eq!(layout(3, 100, 400).columns, 3);
    }
}
