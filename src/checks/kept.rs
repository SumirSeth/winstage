//! Kept pictures: how a window should look. They are plain PNG files in the
//! project's folder, to be looked at, replaced and put under version control.
//! Size and scale are in the file as in any PNG, and the theme can be seen.

use std::{
    fs::{self, File},
    io::BufReader,
    path::{Path, PathBuf},
};

use winstage::{Frame, Result, Step};

pub const FOLDER: &str = "winstage-kept";

/// The folder for a session that was opened from `dir`: at the top of the
/// repository, so that it is the same one from every folder in it.
pub fn folder(dir: &Path) -> PathBuf {
    let top = dir.ancestors().find(|above| above.join(".git").exists());
    top.unwrap_or(dir).join(FOLDER)
}

pub fn check_name(name: &str) -> Result<()> {
    // The same rule as for the pictures of steps.
    match format!("picture:{name}").parse::<Step>() {
        Ok(_) if !name.to_ascii_lowercase().ends_with(".png") => Ok(()),
        Ok(_) => Err("leave out .png, it is added".into()),
        Err(_) => Err(format!("a picture cannot be called {name:?}. Use a plain file name").into()),
    }
}

/// Nothing to compare with later, whatever took it.
pub fn is_one_color(frame: &Frame) -> bool {
    let pixels = frame.bgra().as_chunks::<4>().0;
    pixels.iter().all(|pixel| *pixel == pixels[0])
}

fn path(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{name}.png"))
}

pub fn save(folder: &Path, name: &str, frame: &Frame) -> Result<PathBuf> {
    let path = path(folder, name);
    fs::create_dir_all(folder)?;
    // Never half a picture, whatever happens meanwhile.
    let half = folder.join(format!("{name}.{}.tmp", std::process::id()));
    let written = frame
        .save_png(&half)
        .and_then(|()| Ok(fs::rename(&half, &path)?));
    if let Err(cause) = written {
        let _ = fs::remove_file(half);
        return Err(format!("cannot write {}: {cause}", path.display()).into());
    }
    Ok(path)
}

pub fn load(folder: &Path, name: &str) -> Result<Frame> {
    let path = path(folder, name);
    if !path.exists() {
        let names = names(folder);
        let others = match names.len() {
            0 => String::new(),
            _ => format!(". Kept are {}", names.join(", ")),
        };
        return Err(format!(
            "no picture {name} is kept in {}{others}. If the app looks right now: winstage keep {name}",
            folder.display()
        )
        .into());
    }
    read(&path).map_err(|cause| format!("cannot read {}: {cause}", path.display()).into())
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<_> = entries
        .filter_map(|entry| {
            Some(
                entry
                    .file_name()
                    .to_str()?
                    .strip_suffix(".png")?
                    .to_string(),
            )
        })
        .collect();
    names.sort();
    names.truncate(8);
    names
}

fn read(path: &Path) -> Result<Frame> {
    let mut decoder = png::Decoder::new(BufReader::new(File::open(path)?));
    // Some tools that make files smaller store them another way.
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info()?;
    let mut pixels = vec![0; reader.output_buffer_size().ok_or("it is too large")?];
    let info = reader.next_frame(&mut pixels)?;
    pixels.truncate(info.buffer_size());
    let bgra = match info.color_type {
        png::ColorType::Rgba => {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            pixels
        }
        png::ColorType::GrayscaleAlpha => {
            let pixels = pixels.as_chunks::<2>().0.iter();
            pixels
                .flat_map(|&[gray, alpha]| [gray, gray, gray, alpha])
                .collect()
        }
        _ => return Err("it is no picture that winstage can use".into()),
    };
    let dpi = reader
        .info()
        .pixel_dims
        .map_or([96.0; 2], |dims| match dims.unit {
            png::Unit::Meter => {
                [dims.xppu, dims.yppu].map(|per| (f64::from(per) * 0.0254).round() as f32)
            }
            png::Unit::Unspecified => [96.0; 2],
        });
    Frame::from_bgra(info.width, info.height, dpi.map(|dpi| dpi.max(1.0)), bgra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_picture_comes_back_with_its_scale() {
        let folder = std::env::temp_dir().join(format!("winstage kept {}", std::process::id()));
        let frame = Frame::from_bgra(1, 2, [144.0; 2], vec![1, 2, 3, 255, 4, 5, 6, 255]).unwrap();
        assert!(
            load(&folder, "a")
                .unwrap_err()
                .to_string()
                .contains("winstage keep a")
        );
        save(&folder, "a", &frame).unwrap();
        let again = load(&folder, "a").unwrap();
        assert_eq!((again.size(), again.dpi()), (frame.size(), frame.dpi()));
        assert_eq!(again.bgra(), frame.bgra());
        let other = load(&folder, "b").unwrap_err().to_string();
        assert!(other.contains("Kept are a"), "{other}");
        fs::write(folder.join("c.png"), "text").unwrap();
        assert!(
            load(&folder, "c")
                .unwrap_err()
                .to_string()
                .contains("cannot read")
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn names_are_plain() {
        assert!(check_name("Main window 2").is_ok());
        for wrong in ["", "a/b", "..", "nul", "a.png"] {
            assert!(check_name(wrong).is_err(), "{wrong}");
        }
    }
}
