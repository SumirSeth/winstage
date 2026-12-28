//! Reading recordings: the flicker and frames commands, and pictures of flickers.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use winstage::{
    Blip, CheckOptions, FrameInfo, RecordingReader, Report, Result, check as find_blips,
};

use super::{
    Answer, COULD_NOT_RUN, FINE, FOUND,
    args::{FlickerRequest, FramesRequest, Range},
    error,
    image::{Area, Image, Panel, changed, strip},
};

/// More than this and the first ones tell enough.
const MOST_LISTED: usize = 50;
const MOST_FRAMES: usize = 40;

pub fn open(path: &Path) -> Result<RecordingReader> {
    if !path.is_file() {
        return Err(error(format!(
            "no recording at {}. winstage run --record makes one",
            path.display()
        )));
    }
    RecordingReader::open(path)
        .map_err(|cause| error(format!("cannot read {}: {cause}", path.display())))
}

/// Fails when there is nothing to check, so an empty list of blips means
/// something was looked at.
pub fn look_for_blips(recording: &mut RecordingReader, options: &CheckOptions) -> Result<Report> {
    enough_frames(recording.info())?;
    let report = find_blips(recording, options)?;
    if report.judged > 0 {
        return Ok(report);
    }
    let limit = options.max_time.as_millis();
    Err(error(if report.slow > 0 {
        format!(
            "every frame stayed longer than the {limit} ms a flicker may last, so nothing was checked. Check while something animates. If the app draws slowly, raise --max-ms. {OPTIMISE}"
        )
    } else {
        format!(
            "no frame has a visible one of the same window right before and after it, so nothing was checked. {} {OPTIMISE}",
            dropped(recording.dropped())
        )
    }))
}

/// For a debug build, in which recording takes 20 times as long.
const OPTIMISE: &str = "In a debug build, put [profile.dev.package.winstage] with opt-level = 3 into the Cargo.toml of the app's workspace";

fn dropped(count: usize) -> String {
    match count {
        1 => "1 frame was dropped.".into(),
        count => format!("{count} frames were dropped."),
    }
}

/// Dropped frames make a check incomplete.
pub fn incomplete(recording: &RecordingReader) -> Option<String> {
    let count = recording.dropped();
    (count > 0).then(|| {
        format!(
            "{} A flicker there would be missed. Recording was too slow, or reached its limit of 1 GB. {OPTIMISE}, or record a smaller window for a shorter time",
            dropped(count)
        )
    })
}

/// What was recorded and compared.
pub fn counts(recording: &RecordingReader, report: Option<&Report>) -> Vec<(&'static str, Value)> {
    let mut fields = vec![
        ("frames", json!(recording.info().len())),
        ("dropped", json!(recording.dropped())),
        ("complete", json!(recording.complete())),
    ];
    if let Some(report) = report {
        fields.push((
            "checked",
            json!({
                "pairs": report.pairs, "judged": report.judged,
                "slow": report.slow, "gaps": report.gaps, "jumps": report.jumps
            }),
        ));
    }
    fields
}

fn enough_frames(frames: &[FrameInfo]) -> Result<()> {
    if frames.is_empty() {
        return Err(error(
            "the recording has no frames, so nothing was checked. Call probe.d2d, probe.swap_chain or probe.frame each time the app draws, and add a step such as wait:500",
        ));
    }
    let mut seen: HashMap<u64, usize> = HashMap::new();
    for frame in frames.iter().filter(|frame| frame.placement.visible) {
        *seen.entry(frame.placement.window).or_default() += 1;
    }
    let Some(&most) = seen.values().max() else {
        return Err(error(format!(
            "the window was hidden in all {} frames, so nothing was checked. Show it as usual: the desktop it is on is already hidden",
            frames.len()
        )));
    };
    if most < 3 {
        return Err(error(format!(
            "no window drew more than {most} visible frames, so nothing was checked. A flicker needs a frame before and after it. Add a step such as wait:500 while the app animates"
        )));
    }
    Ok(())
}

pub fn flicker(request: &FlickerRequest) -> Result<Answer> {
    let path = std::path::absolute(&request.recording)?;
    let mut recording = open(&path)?;
    let mut code = FINE;
    let mut problems = Vec::new();
    let report = match look_for_blips(&mut recording, &request.options) {
        Ok(report) => {
            problems.extend(summary(&report.blips));
            Some(report)
        }
        Err(cause) => {
            code = COULD_NOT_RUN;
            problems.push(cause.to_string());
            None
        }
    };
    if report.is_some() {
        problems.extend(incomplete(&recording));
    }
    let mut fields = vec![("ok", json!(problems.is_empty()))];
    if !problems.is_empty() {
        code = code.max(FOUND);
        fields.push(("problems", json!(problems)));
    }
    fields.push(("recording", json!(super::text(&path))));
    fields.extend(counts(&recording, report.as_ref()));
    if let Some(report) = &report {
        fields.push(("flickers", list(&report.blips, &[])));
    }
    let fields = fields
        .into_iter()
        .map(|(name, value)| (name.into(), value))
        .collect();
    Ok(Answer { code, fields })
}

pub fn summary(blips: &[Blip]) -> Option<String> {
    let first = blips.first()?;
    let count = match blips.len() {
        1 => "1 flicker".into(),
        count if count > MOST_LISTED => format!("{count} flickers, the first {MOST_LISTED} listed"),
        count => format!("{count} flickers"),
    };
    Some(format!(
        "found {count}. The first is at frame {}. See it with winstage frames RECORDING --around {}",
        first.index, first.index
    ))
}

/// Blips as JSON, each with its picture when there is one.
pub fn list(blips: &[Blip], pictures: &[PathBuf]) -> Value {
    blips
        .iter()
        .take(MOST_LISTED)
        .enumerate()
        .map(|(index, blip)| {
            let mut value = blip.to_json();
            value["time_ms"] = json!(rounded(blip.time.as_secs_f64() * 1000.0));
            if let Some(picture) = pictures.get(index) {
                value["picture"] = json!(super::text(picture));
            }
            value
        })
        .collect()
}

/// A blip cut out of the frames before, during and after it.
pub struct Hit {
    pub index: usize,
    pub frames: usize,
    pub pixels: usize,
    pub mark: Area,
    pub view: Area,
    /// Caption, time in milliseconds, and pixels.
    pub shots: Vec<(String, f64, Image)>,
    pub difference: Image,
    /// The first frame of the blip, whole.
    pub whole: Image,
    pub whole_mark: Area,
}

fn mark_of(blip: &Blip) -> Area {
    let bounds = blip.bounds;
    Area::new(
        bounds.x.into(),
        bounds.y.into(),
        bounds.width.into(),
        bounds.height.into(),
    )
}

impl Hit {
    pub fn load(recording: &mut RecordingReader, blip: &Blip, tolerance: u8) -> Result<Self> {
        let first = recording
            .info()
            .get(blip.index)
            .cloned()
            .ok_or_else(|| error("a blip points outside the recording"))?;
        // Other windows may have drawn in between.
        let same: Vec<FrameInfo> = recording
            .info()
            .iter()
            .filter(|frame| {
                frame.placement.window == first.placement.window && frame.placement.visible
            })
            .cloned()
            .collect();
        let position = same
            .iter()
            .position(|frame| frame.index == first.index)
            .ok_or_else(|| error("a blip points at a hidden frame"))?;
        let from = position.saturating_sub(1);
        let to = (position + blip.frames).min(same.len() - 1);
        let near = &same[from..=to];
        let limit = near
            .iter()
            .map(|frame| Area::of(frame.size, frame.placement))
            .reduce(Area::union)
            .expect("at least one frame");
        let mark = mark_of(blip);
        let view = mark.with_context(limit);
        let mut shots = Vec::new();
        let mut whole = None;
        for info in near {
            let frame = recording.frame(info.index)?;
            let part = if info.index < first.index {
                "Before"
            } else if info.index == same[to].index && to == position + blip.frames {
                "After"
            } else {
                "During"
            };
            let image = Image::cut(&frame, info.placement, view);
            shots.push((
                format!("{part}, frame {}", info.index),
                info.time.as_secs_f64() * 1000.0,
                image,
            ));
            if info.index == first.index {
                let area = Area::of(info.size, info.placement);
                whole = Some((Image::cut(&frame, info.placement, area), area));
            }
        }
        let (whole, area) = whole.expect("the first frame was read");
        let during = position - from;
        let mark_in_view = relative(mark, view);
        let difference = Image::difference(
            [&shots[0].2, &shots[during].2, &shots[shots.len() - 1].2],
            mark_in_view,
            tolerance,
        );
        Ok(Self {
            index: blip.index,
            frames: blip.frames,
            pixels: blip.pixels,
            mark: mark_in_view,
            view,
            shots,
            difference,
            whole,
            whole_mark: relative(mark, area),
        })
    }

    /// One line on where and how large.
    pub fn place(&self) -> String {
        format!(
            "{} pixels in an area of {} × {} at {}, {} on screen",
            grouped(self.pixels),
            self.mark.width,
            self.mark.height,
            self.view.x + self.mark.x,
            self.view.y + self.mark.y
        )
    }

    pub fn picture(&self) -> Result<Image> {
        let mut panels: Vec<_> = self
            .shots
            .iter()
            .map(|(title, time, image)| Panel {
                title: title.clone(),
                detail: format!("{time:.1} ms"),
                image: image.clone(),
                mark: Some(self.mark),
            })
            .collect();
        panels.push(Panel {
            title: "Difference".into(),
            detail: "in the marked area".into(),
            image: self.difference.clone(),
            mark: None,
        });
        let heading = format!("Blip at frame {}: {}", self.index, self.place());
        Ok(strip(&heading, &panels)?.0)
    }
}

/// 170720 as 170,720.
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn relative(area: Area, to: Area) -> Area {
    Area::new(area.x - to.x, area.y - to.y, area.width, area.height)
}

/// The frames to show, as positions in `info`.
fn choose(info: &[FrameInfo], range: Range) -> Result<Vec<usize>> {
    let last = info
        .len()
        .checked_sub(1)
        .ok_or_else(|| error("the recording has no frames"))?;
    let outside = |index| {
        error(format!(
            "no frame {index}. The recording has frames 0 to {last}"
        ))
    };
    match range {
        Range::Around(index) => {
            let window = info
                .get(index)
                .ok_or_else(|| outside(index))?
                .placement
                .window;
            let same: Vec<_> = (0..info.len())
                .filter(|&other| info[other].placement.window == window)
                .collect();
            let position = same.partition_point(|&other| other < index);
            let to = (position + 2).min(same.len() - 1);
            Ok(same[position.saturating_sub(2)..=to].to_vec())
        }
        Range::Between(from, to) => {
            if to > last {
                return Err(outside(to));
            }
            if to - from >= MOST_FRAMES {
                return Err(error(format!(
                    "{} frames are too many to read in one picture. Ask for up to {MOST_FRAMES}",
                    to - from + 1
                )));
            }
            Ok((from..=to).collect())
        }
    }
}

pub fn frames(request: &FramesRequest) -> Result<Answer> {
    let path = std::path::absolute(&request.recording)?;
    let mut recording = open(&path)?;
    let info = recording.info().to_vec();
    let chosen = choose(&info, request.range)?;
    let tolerance = CheckOptions::default().tolerance;

    // First find what changes, holding two frames at a time, then cut that out.
    let mut all: Option<Area> = None;
    let mut part: Option<Area> = None;
    let mut counts: Vec<Option<usize>> = Vec::new();
    let mut latest = Vec::new();
    for &index in &chosen {
        let placement = info[index].placement;
        let area = Area::of(info[index].size, placement);
        all = Some(all.map_or(area, |all| all.union(area)));
        let frame = recording.frame(index)?;
        let same = latest
            .iter()
            .position(|&(other, _): &(usize, _)| info[other].placement.window == placement.window)
            .map(|position| latest.swap_remove(position));
        counts.push(same.map(|(other, before)| {
            let (pixels, area) = changed(
                (&before, info[other].placement),
                (&frame, placement),
                tolerance,
            );
            part = match (part, area) {
                (Some(part), Some(area)) => Some(part.union(area)),
                (part, area) => part.or(area),
            };
            pixels
        }));
        latest.push((index, frame));
    }
    drop(latest);
    let all = all.expect("at least one frame was chosen");
    if all.width > 16_384 || all.height > 16_384 {
        return Err(error(
            "the window moved too far between these frames to show them together. Ask for fewer",
        ));
    }
    let view = part
        .filter(|_| !request.full)
        .map_or(all, |part| part.with_context(all));

    let several = chosen
        .iter()
        .any(|&index| info[index].placement.window != info[chosen[0]].placement.window);
    let mut panels = Vec::new();
    let mut listed = Vec::new();
    for (&index, count) in chosen.iter().zip(&counts) {
        let frame = &info[index];
        let time = frame.time.as_secs_f64() * 1000.0;
        let mut title = format!("Frame {index}");
        if let Some(label) = &frame.label {
            title.push_str(&format!(", {label}"));
        }
        if several {
            title.push_str(&format!(", window {:x}", frame.placement.window));
        }
        if !frame.placement.visible {
            title.push_str(", hidden");
        }
        let detail = match count {
            Some(count) => format!("{time:.1} ms, {count} px changed"),
            None => format!("{time:.1} ms"),
        };
        panels.push(Panel {
            title,
            detail,
            image: Image::cut(&recording.frame(index)?, frame.placement, view),
            mark: None,
        });
        listed.push(json!({
            "index": index, "time_ms": rounded(time), "changed_pixels": count
        }));
    }
    let name = path.file_name().map(super::text).unwrap_or_default();
    let heading = format!(
        "{name}: {} × {} pixels at {}, {} on screen",
        view.width, view.height, view.x, view.y
    );
    let (picture, scale) = strip(&heading, &panels)?;
    let out = match &request.out {
        Some(out) => std::path::absolute(out)?,
        None => path.with_file_name(format!(
            "frames-{}-{}.png",
            chosen[0],
            chosen[chosen.len() - 1]
        )),
    };
    std::fs::write(&out, picture.png()?)
        .map_err(|cause| error(format!("cannot write {}: {cause}", out.display())))?;
    Ok(Answer {
        code: FINE,
        fields: super::fields(json!({
            "ok": true,
            "picture": super::text(&out),
            "area": view.to_json(),
            "scale": rounded(scale),
            "frames": listed,
        })),
    })
}

pub fn rounded(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use winstage::{Frame, Placement, RecordingWriter, Rect};

    fn info(windows: &[(u64, bool)]) -> Vec<FrameInfo> {
        windows
            .iter()
            .enumerate()
            .map(|(index, &(window, visible))| FrameInfo {
                index,
                time: Duration::from_millis(index as u64),
                placement: Placement {
                    window,
                    x: 0,
                    y: 0,
                    visible,
                },
                size: [1, 1],
                dpi: [96.0; 2],
                label: None,
                dropped_before: 0,
            })
            .collect()
    }

    /// Five frames of a window at -30, 40 that moves right by 2 pixels a frame.
    /// The fourth has a black block.
    fn recording(path: &Path) -> RecordingReader {
        let mut writer = RecordingWriter::create(path, 1 << 20).unwrap();
        for index in 0..5u32 {
            let mut pixels = [230, 200, 180, 255].repeat(300 * 200);
            if index == 3 {
                for y in 50..60 {
                    let at = (y * 300 + 100) * 4;
                    pixels[at..at + 80].copy_from_slice(&[0, 0, 0, 255].repeat(20));
                }
            }
            let placement = Placement {
                window: 1,
                x: -30 + 2 * index as i32,
                y: 40,
                visible: true,
            };
            let frame = Frame::from_bgra(300, 200, [96.0; 2], pixels).unwrap();
            let time = Duration::from_millis(16 * u64::from(index));
            writer.push(time, placement, None, frame).unwrap();
        }
        writer.finish().unwrap();
        RecordingReader::open(path).unwrap()
    }

    #[test]
    fn a_hit_is_cut_out_where_it_sat_on_screen() {
        let path = std::env::temp_dir().join(format!("winstage-hit-{}.wsr", std::process::id()));
        let mut recording = recording(&path);
        let blip = Blip {
            window: 1,
            index: 3,
            time: Duration::from_millis(48),
            frames: 1,
            bounds: Rect::new(76, 90, 20, 10),
            pixels: 200,
        };
        let hit = Hit::load(&mut recording, &blip, 2).unwrap();
        drop(recording);
        std::fs::remove_file(path).unwrap();
        let titles: Vec<_> = hit.shots.iter().map(|shot| shot.0.as_str()).collect();
        assert_eq!(
            titles,
            ["Before, frame 2", "During, frame 3", "After, frame 4"]
        );
        let dark = |image: &Image| {
            let mark = hit.mark;
            image
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter(|&(at, pixel)| {
                    let (x, y) = (at as u32 % image.width, at as u32 / image.width);
                    let inside = (mark.x..mark.x + mark.width).contains(&x.into())
                        && (mark.y..mark.y + mark.height).contains(&y.into());
                    inside && pixel[..3] == [0, 0, 0]
                })
                .count()
        };
        assert_eq!([0, 1, 2].map(|shot| dark(&hit.shots[shot].2)), [0, 200, 0]);
        // In the window the block sits at 100, 50.
        assert_eq!(hit.whole_mark, Area::new(100, 50, 20, 10));
        let picture = hit.picture().unwrap();
        assert!(picture.width > 700, "a small area is enlarged");
    }

    #[test]
    fn numbers_are_grouped() {
        assert_eq!(
            [7, 170, 1000, 1234567].map(grouped),
            ["7", "170", "1,000", "1,234,567"]
        );
    }

    #[test]
    fn a_check_of_nothing_is_an_error() {
        for (frames, expected) in [
            (vec![], "no frames"),
            (vec![(1, false); 9], "hidden in all 9"),
            (vec![(1, true), (2, true), (1, true)], "more than 2"),
        ] {
            let error = enough_frames(&info(&frames)).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
        assert!(enough_frames(&info(&[(1, true); 3])).is_ok());
    }

    #[test]
    fn many_windows_are_counted_quickly() {
        let mut frames: Vec<_> = (0..80_000).map(|window| (window, true)).collect();
        frames.extend([(5, true), (5, true)]);
        let frames = info(&frames);
        let start = std::time::Instant::now();
        enough_frames(&frames).unwrap();
        // Counting them again for each frame takes over a minute.
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn around_stays_with_the_window_and_inside_the_recording() {
        let frames = info(&[
            (1, true),
            (2, true),
            (1, true),
            (1, true),
            (2, true),
            (1, true),
        ]);
        let around = |index| choose(&frames, Range::Around(index)).unwrap();
        assert_eq!(around(3), [0, 2, 3, 5]);
        assert_eq!(around(0), [0, 2, 3]);
        assert_eq!(around(4), [1, 4]);
        assert_eq!(choose(&frames, Range::Between(1, 3)).unwrap(), [1, 2, 3]);
        for range in [Range::Around(6), Range::Between(0, 6)] {
            let error = choose(&frames, range).unwrap_err().to_string();
            assert!(error.contains("frames 0 to 5"), "{error}");
        }
    }
}
