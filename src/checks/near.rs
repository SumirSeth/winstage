//! What was probably meant, for a check that fails.

/// A text in quotes, cut to what is worth reading.
pub fn quoted(text: &str) -> String {
    const MOST: usize = 80;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MOST {
        return format!("\"{line}\"");
    }
    format!("\"{}…\"", line.chars().take(MOST).collect::<String>())
}

/// Why `wanted` is in none of these texts.
pub fn in_texts(wanted: &str, texts: &[(String, String)]) -> String {
    let lower = wanted.to_lowercase();
    let told = |(owner, shown): &(String, String)| format!("{owner} {}", quoted(shown));
    if let Some(text) = texts
        .iter()
        .find(|(_, shown)| shown.to_lowercase().contains(&lower))
    {
        return format!("only with other capitals: {}", told(text));
    }
    // Of two that are as like, the first: titles come last.
    let mut best: Option<(f64, &(String, String))> = None;
    for text in texts {
        let likeness = likeness(&lower, &text.1.to_lowercase());
        if best.is_none_or(|(most, _)| likeness > most) {
            best = Some((likeness, text));
        }
    }
    match best {
        Some((likeness, text)) if likeness >= 0.5 => format!("not there. Nearest: {}", told(text)),
        Some(_) => {
            let some: Vec<_> = texts
                .iter()
                .take(4)
                .map(|(_, shown)| quoted(shown))
                .collect();
            let more = if texts.len() > some.len() {
                " and more"
            } else {
                ""
            };
            format!(
                "not there, and nothing like it. There is {}{more}",
                some.join(", ")
            )
        }
        None => "not there. The app shows no text that can be read".into(),
    }
}

/// How well `wanted` fits the best part of `text`, from 0 to 1. Another digit is
/// half as bad as another letter: a count that is wrong is still that count.
pub fn likeness(wanted: &str, text: &str) -> f64 {
    let wanted: Vec<char> = wanted.chars().take(100).collect();
    // Letters to change, add or leave out, where the text around it is free.
    let mut row = vec![0; text.chars().take(400).count() + 1];
    for (index, letter) in wanted.iter().enumerate() {
        let mut corner = row[0];
        row[0] = 2 * (index + 1);
        for (at, other) in text.chars().take(400).enumerate() {
            let apart = match (*letter == other, letter.is_numeric() && other.is_numeric()) {
                (true, _) => 0,
                (_, true) => 1,
                _ => 2,
            };
            let same = corner + apart;
            corner = row[at + 1];
            row[at + 1] = same.min(corner + 2).min(row[at] + 2);
        }
    }
    let least = row.into_iter().min().unwrap_or(0);
    1.0 - least as f64 / (2 * wanted.len().max(1)) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_text_is_named() {
        let texts: Vec<_> = ["File", "3 notes", "Could not save the note"]
            .map(|text| ("a text".to_string(), text.to_string()))
            .into();
        assert!(in_texts("saved", &texts).ends_with("Nearest: a text \"Could not save the note\""));
        assert!(in_texts("4 notes", &texts).ends_with("Nearest: a text \"3 notes\""));
        assert!(in_texts("file", &texts).starts_with("only with other capitals"));
        assert!(in_texts("Zebra", &texts).contains("nothing like it. There is \"File\""));
        assert!(in_texts("x", &[]).contains("no text"));
    }

    #[test]
    fn a_count_that_is_wrong_is_nearer_than_the_title() {
        let texts: Vec<_> = ["Search", "1 contact", "Contacts"]
            .map(|text| ("a text".to_string(), text.to_string()))
            .into();
        for wanted in ["0 contacts", "2 contacts"] {
            let near = in_texts(wanted, &texts);
            assert!(near.ends_with("Nearest: a text \"1 contact\""), "{near}");
        }
        // As like as each other: the title is the last.
        let texts = [texts[2].clone(), ("the title".into(), "Contacts".into())];
        let near = in_texts("Contakts", &texts);
        assert!(near.ends_with("Nearest: a text \"Contacts\""), "{near}");
    }

    #[test]
    fn long_texts_are_cut() {
        assert!(quoted(&"a b\n".repeat(100)).chars().count() < 90);
    }
}
