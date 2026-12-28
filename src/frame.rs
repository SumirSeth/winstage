use crate::{Result, invalid};
use std::io::BufWriter;
use std::path::Path;

/// A rectangle in physical pixels. Its top left corner may lie outside the
/// window or the main display, and is negative then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "x": self.x, "y": self.y, "width": self.width, "height": self.height
        })
    }
}

/// Top-down, tightly packed BGRA8 pixels with straight (unassociated) alpha.
#[derive(Debug)]
pub struct Frame {
    width: u32,
    height: u32,
    dpi: [f32; 2],
    bgra: Box<[u8]>,
}

impl Frame {
    pub fn from_bgra(width: u32, height: u32, dpi: [f32; 2], bgra: Vec<u8>) -> Result<Self> {
        if bgra.len() != byte_len(width, height)? {
            return Err(invalid("BGRA byte count does not match frame size"));
        }
        if !dpi.into_iter().all(|dpi| dpi.is_finite() && dpi > 0.0) {
            return Err(invalid("DPI must be finite and positive"));
        }
        Ok(Self {
            width,
            height,
            dpi,
            bgra: bgra.into_boxed_slice(),
        })
    }

    pub fn size(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    pub fn dpi(&self) -> [f32; 2] {
        self.dpi
    }

    pub fn bgra(&self) -> &[u8] {
        &self.bgra
    }

    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<()> {
        let file = BufWriter::new(std::fs::File::create(path)?);
        let mut encoder = png::Encoder::new(file, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // Four times as fast as the default, for files a few times as large.
        encoder.set_compression(png::Compression::Fastest);
        let [xppu, yppu] = self.dpi.map(|dpi| (f64::from(dpi) / 0.0254).round() as u32);
        encoder.set_pixel_dims(Some(png::PixelDimensions {
            xppu,
            yppu,
            unit: png::Unit::Meter,
        }));
        let mut writer = encoder.write_header()?;
        let mut rgba = self.bgra.to_vec();
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        writer.write_image_data(&rgba)?;
        writer.finish()?;
        Ok(())
    }
}

pub(crate) fn byte_len(width: u32, height: u32) -> Result<usize> {
    if width == 0 || height == 0 {
        return Err(invalid("frame dimensions must be positive"));
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .filter(|&bytes| bytes <= isize::MAX as usize)
        .ok_or_else(|| invalid("frame is too large"))
}
