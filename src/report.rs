//! report.html: one file, no scripts, nothing loaded from elsewhere.
//!
//! Everything the app chose is escaped, and the page's policy forbids scripts
//! and network requests in case something slips through.

use std::{fmt::Write, time::Duration};

use serde_json::Value;
use winstage::Result;

use crate::{
    checks::Task,
    cli::{Area, Ended, Hit, Image},
    session::changes,
};

pub struct Page<'a> {
    pub app: String,
    pub command: String,
    pub problems: &'a [String],
    pub outcome: Ended,
    pub time: Duration,
    pub wanted: &'a [Task],
    /// The controls before the first step.
    pub before: &'a [Value],
    pub steps: &'a [Value],
    /// One for each step.
    pub notes: &'a [Option<&'a str>],
    /// None unless frames were recorded.
    pub frames: Option<usize>,
    pub dropped: usize,
    /// None unless the recording was checked.
    pub blip_count: Option<usize>,
    pub hits: &'a [Hit],
    pub pictures: Vec<Picture>,
    pub output: Vec<String>,
}

pub struct Picture {
    pub name: String,
    pub png: Vec<u8>,
    pub controls: Vec<Value>,
}

pub fn html(page: &Page) -> Result<String> {
    let mut html = String::new();
    write!(
        html,
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'\">\n\
         <meta name=\"viewport\" content=\"width=device-width\">\n\
         <title>{} - winstage</title>\n<style>\n{}</style>\n</head>\n<body>\n",
        escape(&page.app),
        include_str!("report.css")
    )?;
    head(&mut html, page)?;
    steps(&mut html, page)?;
    blips(&mut html, page)?;
    pictures(&mut html, page)?;
    if !page.output.is_empty() {
        write!(
            html,
            "<section>\n<h2>App output, last lines</h2>\n<pre>{}</pre>\n</section>\n",
            escape(&page.output.join("\n"))
        )?;
    }
    html.push_str("</body>\n</html>\n");
    Ok(html)
}

fn head(html: &mut String, page: &Page) -> Result<()> {
    let (class, verdict) = match page.problems.len() {
        0 => ("good", "Passed".into()),
        1 => ("bad", "1 problem".into()),
        count => ("bad", format!("{count} problems")),
    };
    write!(
        html,
        "<header>\n<h1>{}</h1>\n<p class=\"command\"><code>{}</code></p>\n\
         <p class=\"verdict {class}\">{verdict}</p>\n<div class=\"facts\">",
        escape(&page.app),
        escape(&page.command)
    )?;
    let mut fact = |name: &str, value: String| write!(html, "<span>{name} <b>{value}</b></span>");
    if !page.wanted.is_empty() {
        let done = page.steps.iter().filter(|step| step["ok"] == true).count();
        fact("Steps", format!("{done} of {}", page.wanted.len()))?;
    }
    if let Some(frames) = page.frames {
        fact("Frames", frames.to_string())?;
        if page.dropped > 0 {
            fact("Dropped", page.dropped.to_string())?;
        }
    }
    if let Some(count) = page.blip_count {
        fact("Flickers", count.to_string())?;
    }
    match page.outcome {
        Ended::Exited(code) if code > i32::MAX as u32 => {
            fact("Exit code", format!("0x{code:08X}"))?
        }
        Ended::Exited(code) => fact("Exit code", code.to_string())?,
        Ended::AfterSteps if page.steps.last().is_some_and(|step| step["ok"] == false) => {
            fact("Ended", "after the failed step".into())?
        }
        Ended::AfterSteps => fact("Ended", "after the last step".into())?,
        Ended::TimedOut | Ended::NoWindow => fact("Ended by", "timeout".into())?,
        Ended::Cancelled => fact("Ended by", "cancel".into())?,
    }
    fact("Time", format!("{:.1} s", page.time.as_secs_f64()))?;
    html.push_str("</div>\n");
    if !page.problems.is_empty() {
        html.push_str("<ul class=\"problems\">\n");
        for problem in page.problems {
            writeln!(html, "<li>{}</li>", escape(problem))?;
        }
        html.push_str("</ul>\n");
    }
    html.push_str("</header>\n");
    Ok(())
}

fn steps(html: &mut String, page: &Page) -> Result<()> {
    if page.wanted.is_empty() {
        return Ok(());
    }
    html.push_str(
        "<section>\n<h2>Steps</h2>\n<div class=\"scroll\"><table class=\"steps\">\n\
         <tr><th>#</th><th>Step</th><th class=\"result\">Result</th><th>Changed controls</th><th class=\"number\">Time</th></tr>\n",
    );
    let mut before = page.before.to_vec();
    for (index, step) in page.steps.iter().enumerate() {
        // Missing when the step closed the app.
        let (changes, next) = match step["controls"].as_array() {
            Some(controls) => changes::of_lists(&before, controls, step["controls_cut"] == true),
            None => (changes::Changes::default(), before),
        };
        let mut notes = Vec::new();
        if let Some(cause) = step["error"].as_str() {
            notes.push(format!("<span class=\"bad\">{}</span>", escape(cause)));
        } else {
            let id = |control: &Value| format!("<code>{}</code>", escape(&plain(&control["id"])));
            notes.extend(changes.added.iter().map(|new| format!("{} added", id(new))));
            notes.extend(
                changes.changed.iter().map(|control| {
                    format!("{} {}", id(control), escape(&plain(&control["state"])))
                }),
            );
            notes.extend(
                changes
                    .removed
                    .iter()
                    .map(|old| format!("{} removed", id(old))),
            );
            if !changes.moved.is_empty() {
                notes.push(format!(
                    "<span class=\"soft\">{} moved or resized</span>",
                    changes.moved.len()
                ));
            }
        }
        if let Some(note) = page.notes.get(index).copied().flatten() {
            notes.push(format!("<span class=\"soft\">{}</span>", escape(note)));
        }
        const MOST: usize = 6;
        if notes.len() > MOST {
            let more = notes.len() - (MOST - 1);
            notes.truncate(MOST - 1);
            notes.push(format!("<span class=\"soft\">and {more} more</span>"));
        }
        before = next;
        let (class, result) = if step["ok"] == true {
            ("good", "Done")
        } else {
            ("bad", "Failed")
        };
        writeln!(
            html,
            "<tr><td class=\"soft\">{}</td><td><code>{}</code></td><td class=\"result {class}\">{result}</td><td>{}</td><td class=\"number soft\">{:.0} ms</td></tr>",
            index + 1,
            escape(&plain(&step["step"])),
            notes.join("<br>"),
            step["ms"].as_f64().unwrap_or(0.0)
        )?;
    }
    for (index, step) in page.wanted.iter().enumerate().skip(page.steps.len()) {
        writeln!(
            html,
            "<tr class=\"not-run\"><td>{}</td><td><code>{}</code></td><td class=\"result\">Not run</td><td></td><td></td></tr>",
            index + 1,
            escape(&step.to_string())
        )?;
    }
    html.push_str("</table></div>\n</section>\n");
    Ok(())
}

fn blips(html: &mut String, page: &Page) -> Result<()> {
    let Some(count) = page.blip_count else {
        return Ok(());
    };
    html.push_str("<section>\n<h2>Flickers</h2>\n");
    if count == 0 {
        html.push_str("<p class=\"soft\">None found.</p>\n");
    } else if count > page.hits.len() {
        writeln!(
            html,
            "<p class=\"soft\">The first {} of {count}. result.json lists more.</p>",
            page.hits.len()
        )?;
    }
    for hit in page.hits {
        let length = match hit.frames {
            1 => "1 frame".into(),
            frames => format!("{frames} frames"),
        };
        write!(
            html,
            "<div class=\"blip\">\n<h3>Frame {}, for {length}</h3>\n<p class=\"soft\">{}</p>\n<div class=\"strip\">\n",
            hit.index,
            hit.place()
        )?;
        let width = f64::from(hit.difference.width);
        let height = f64::from(hit.difference.height);
        // All fit side by side. Wide ones would get too small, so they take
        // half a row each, or all of it.
        let count = hit.shots.len() as f64 + 1.0;
        let across = if width > 252.0 && width > 2.0 * height {
            if width > 520.0 { 1056.0 } else { 520.0 }
        } else {
            ((1056.0 - 16.0 * (count - 1.0)) / count).floor().max(160.0)
        };
        let fit = (across / width).min(420.0 / height);
        let scale = if fit >= 1.0 {
            fit.min(8.0).floor()
        } else {
            fit
        };
        for (title, time, image) in &hit.shots {
            figure(
                html,
                title,
                &format!("{time:.1} ms"),
                image,
                scale,
                Some(hit.mark),
            )?;
        }
        figure(
            html,
            "Difference",
            "in the marked area",
            &hit.difference,
            scale,
            None,
        )?;
        html.push_str("</div>\n");
        // The whole window says where this is, unless the cut already shows it all.
        if hit.whole.width > hit.difference.width || hit.whole.height > hit.difference.height {
            let shrink = (720.0 / f64::from(hit.whole.width))
                .min(420.0 / f64::from(hit.whole.height))
                .min(1.0);
            let small = hit.whole.scaled(shrink);
            let at = |value: i64| (value as f64 * shrink).round() as i64;
            let mark = Area::new(
                at(hit.whole_mark.x),
                at(hit.whole_mark.y),
                at(hit.whole_mark.width).max(1),
                at(hit.whole_mark.height).max(1),
            );
            html.push_str("<div class=\"where\">\n");
            figure(
                html,
                "Whole window",
                &format!(
                    "Frame {}, {} × {}",
                    hit.index, hit.whole.width, hit.whole.height
                ),
                &small,
                1.0,
                Some(mark),
            )?;
            html.push_str("</div>\n");
        }
        html.push_str("</div>\n");
    }
    html.push_str("</section>\n");
    Ok(())
}

fn figure(
    html: &mut String,
    title: &str,
    detail: &str,
    image: &Image,
    scale: f64,
    mark: Option<Area>,
) -> Result<()> {
    let sharp = if scale > 1.0 { " class=\"sharp\"" } else { "" };
    write!(
        html,
        "<figure><figcaption>{}<span>{}</span></figcaption><div class=\"image\"><img{sharp} width=\"{:.0}\" height=\"{:.0}\" alt=\"{}\" src=\"{}\">",
        escape(title),
        escape(detail),
        f64::from(image.width) * scale,
        f64::from(image.height) * scale,
        escape(title),
        data_url(&image.png()?)
    )?;
    if let Some(mark) = mark {
        let share = |part: i64, whole: u32| part as f64 * 100.0 / f64::from(whole);
        write!(
            html,
            "<span class=\"mark\" style=\"left:{:.3}%;top:{:.3}%;width:{:.3}%;height:{:.3}%\"></span>",
            share(mark.x, image.width),
            share(mark.y, image.height),
            share(mark.width, image.width),
            share(mark.height, image.height)
        )?;
    }
    html.push_str("</div></figure>\n");
    Ok(())
}

fn pictures(html: &mut String, page: &Page) -> Result<()> {
    if page.pictures.is_empty() {
        return Ok(());
    }
    html.push_str("<section>\n<h2>Pictures</h2>\n");
    for (index, picture) in page.pictures.iter().enumerate() {
        write!(
            html,
            "<div class=\"picture\">\n<h3>{}</h3>\n",
            escape(&picture.name)
        )?;
        let Some((width, height, ppi)) = png_size(&picture.png) else {
            html.push_str(
                "<p class=\"bad\">This picture is not a readable PNG file.</p>\n</div>\n",
            );
            continue;
        };
        // At the size it has on a screen with that scaling, up to the page width.
        let shown = f64::from(width) * 96.0 / ppi;
        write!(
            html,
            "<p class=\"soft\">{width} × {height}{}</p>\n<div class=\"beside\"><div class=\"image\"><img width=\"{:.0}\" alt=\"{}\" src=\"{}\">",
            if (ppi - 96.0).abs() < 1.0 {
                String::new()
            } else {
                format!(" at {:.0}% scaling", ppi * 100.0 / 96.0)
            },
            shown.max(1.0),
            escape(&format!("What the app drew: {}", picture.name)),
            data_url(&picture.png)
        )?;
        write!(
            html,
            "<svg viewBox=\"0 0 {width} {height}\" preserveAspectRatio=\"none\">"
        )?;
        for control in &picture.controls {
            let part = |name: &str| control["bounds"][name].as_f64();
            if let (Some(x), Some(y), Some(width), Some(height)) =
                (part("x"), part("y"), part("width"), part("height"))
            {
                write!(
                    html,
                    "<rect x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\"><title>{}</title></rect>",
                    escape(&plain(&control["id"]))
                )?;
            }
        }
        html.push_str("</svg></div>\n");
        if picture.controls.is_empty() {
            html.push_str("<p class=\"soft\">No controls.</p>\n</div>\n</div>\n");
            continue;
        }
        html.push_str(
            "<div class=\"list\"><label class=\"outline\"><input type=\"checkbox\"> Outline controls</label>\n",
        );
        let same = index > 0 && page.pictures[index - 1].controls == picture.controls;
        let count = match picture.controls.len() {
            1 => "1 control".into(),
            count => format!("{count} controls"),
        };
        write!(
            html,
            "<details{}><summary>{count}{}</summary>\n<div class=\"scroll\"><table>\n\
             <tr><th>ID</th><th>Name</th><th>Role</th><th>State</th><th class=\"number\">Position</th><th class=\"number\">Size</th></tr>\n",
            if same || picture.controls.len() > 12 {
                ""
            } else {
                " open"
            },
            if same { ", same as above" } else { "" }
        )?;
        for control in &picture.controls {
            writeln!(
                html,
                "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td><td class=\"number soft\">{}</td><td class=\"number soft\">{}</td></tr>",
                escape(&plain(&control["id"])),
                escape(&plain(&control["name"])),
                escape(&plain(&control["role"])),
                escape(&state(&control["state"])),
                pair(&control["bounds"], ["x", "y"], ", "),
                pair(&control["bounds"], ["width", "height"], " × ")
            )?;
        }
        html.push_str("</table></div></details></div>\n</div>\n</div>\n");
    }
    html.push_str("</section>\n");
    Ok(())
}

/// `{"on": true, "value": 3}` reads as `on: true, value: 3`.
fn plain(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| match value {
                Value::Object(_) => format!("{name}: {value}"),
                value => format!("{name}: {}", plain(value)),
            })
            .collect::<Vec<_>>()
            .join(", "),
        value => value.to_string(),
    }
}

/// A control's state without the flags that are off.
fn state(value: &Value) -> String {
    let Some(fields) = value.as_object() else {
        return plain(value);
    };
    fields
        .iter()
        .filter(|(_, value)| !value.is_null() && **value != Value::Bool(false))
        .map(|(name, value)| match value {
            Value::Bool(true) => name.clone(),
            Value::String(text) if text.is_empty() => format!("{name}: empty"),
            Value::Object(_) => format!("{name}: {value}"),
            value => format!("{name}: {}", plain(value)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn pair(bounds: &Value, names: [&str; 2], between: &str) -> String {
    let [first, second] = names.map(|name| bounds[name].as_f64().unwrap_or(0.0));
    format!("{first}{between}{second}")
}

/// Safe in text and in quoted attributes.
fn escape(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => safe.push_str("&amp;"),
            '<' => safe.push_str("&lt;"),
            '>' => safe.push_str("&gt;"),
            '"' => safe.push_str("&quot;"),
            '\'' => safe.push_str("&#39;"),
            '\n' | '\t' => safe.push(ch),
            // Control characters are invalid in HTML. The others reorder the text around them.
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => safe.push('\u{fffd}'),
            ch if ch.is_control() => safe.push('\u{fffd}'),
            ch => safe.push(ch),
        }
    }
    safe
}

/// Width, height and pixels per inch, if this is a PNG that can be decoded.
fn png_size(bytes: &[u8]) -> Option<(u32, u32, f64)> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .ok()?;
    let ppi = match reader.info().pixel_dims {
        Some(size) if matches!(size.unit, png::Unit::Meter) && size.xppu > 0 => {
            (f64::from(size.xppu) * 0.0254).clamp(48.0, 960.0)
        }
        _ => 96.0,
    };
    let (width, height) = (reader.info().width, reader.info().height);
    let mut pixels = vec![0; reader.output_buffer_size()?];
    reader.next_frame(&mut pixels).ok()?;
    Some((width, height, ppi))
}

fn data_url(png: &[u8]) -> String {
    format!("data:image/png;base64,{}", base64(png))
}

pub fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut bits = [0; 4];
        bits[1..=chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes(bits);
        for digit in 0..4 {
            if digit <= chunk.len() {
                text.push(DIGITS[(bits >> (18 - 6 * digit)) as usize & 63].into());
            } else {
                text.push('=');
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn base64_matches_the_standard_examples() {
        for (bytes, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(
                data_url(bytes.as_bytes()),
                format!("data:image/png;base64,{expected}")
            );
        }
    }

    #[test]
    fn nothing_from_the_app_becomes_markup() {
        const EVIL: &str = "</pre><script>alert(1)</script>\"'<img onerror=x>\u{202e}\u{1}";
        let control = json!({
            "id": EVIL, "name": EVIL, "role": EVIL, "state": { EVIL: EVIL },
            "bounds": { "x": EVIL, "y": 0, "width": 1, "height": 1 }
        });
        let mut png = Vec::new();
        let mut writer = png::Encoder::new(&mut png, 1, 1).write_header().unwrap();
        writer.write_image_data(&[0]).unwrap();
        writer.finish().unwrap();
        let steps = [
            json!({ "step": EVIL, "ok": true, "controls": [], "ms": EVIL }),
            json!({ "step": EVIL, "ok": true, "controls": [control] }),
            json!({ "step": EVIL, "ok": false, "error": EVIL, "controls": [control] }),
        ];
        let html = html(&Page {
            app: EVIL.into(),
            command: EVIL.into(),
            problems: &[EVIL.into()],
            outcome: Ended::Exited(0xc000_0005),
            time: Duration::from_secs(1),
            wanted: &["type:<script>".parse().unwrap()],
            before: &[],
            steps: &steps,
            notes: &[Some(EVIL)],
            frames: Some(1),
            dropped: 1,
            blip_count: Some(0),
            hits: &[],
            pictures: vec![
                Picture {
                    name: EVIL.into(),
                    png,
                    controls: vec![control.clone()],
                },
                Picture {
                    name: EVIL.into(),
                    png: b"<script>".to_vec(),
                    controls: vec![],
                },
            ],
            output: vec![EVIL.into()],
        })
        .unwrap();
        for forbidden in ["<script", "<img onerror", "</pre><", "\u{202e}", "\u{1}"] {
            assert!(!html.contains(forbidden), "{forbidden:?} got through");
        }
        // Quotes would end an attribute early.
        assert!(!html.contains("alert(1)&lt;/script&gt;\""));
        assert!(html.contains("&lt;script&gt;alert(1)"));
        assert!(html.contains("not a readable PNG"));
    }
}
