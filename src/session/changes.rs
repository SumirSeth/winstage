//! What is different from before: in the list of controls, and in a picture.

use std::collections::HashMap;

use serde_json::{Map, Value};
use winstage::{Frame, Rect};

#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub added: Vec<Value>,
    /// ID, role and name, the state fields that differ, and in `was` those
    /// that went away.
    pub changed: Vec<Value>,
    /// ID, role and name.
    pub removed: Vec<Value>,
    /// The IDs of those that have another position or size.
    pub moved: Vec<Value>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Adds what there is to an answer.
    pub fn add_to(self, answer: &mut Map<String, Value>) {
        for (name, list) in [
            ("added", self.added),
            ("changed", self.changed),
            ("removed", self.removed),
            ("moved", self.moved),
        ] {
            if !list.is_empty() {
                add_list(answer, name, list);
            }
        }
    }
}

/// An answer names this many controls of a kind. Checks and comparisons see all.
pub const MOST: usize = 300;

/// Adds the first of a list to an answer, and in `more_NAME` how many are left.
pub fn add_list(answer: &mut Map<String, Value>, name: &str, mut list: Vec<Value>) {
    let more = list.len().saturating_sub(MOST);
    list.truncate(MOST);
    answer.insert(name.into(), list.into());
    if more > 0 {
        answer.insert(format!("more_{name}"), more.into());
    }
}

/// The same for a list that may be `cut`. What is missing in such a list may
/// only be unread, so it is not told as gone. Returns also what to compare with
/// the next list: this one, and what is missing in it.
pub fn of_lists(before: &[Value], after: &[Value], cut: bool) -> (Changes, Vec<Value>) {
    let mut changes = of_controls(before, after);
    let mut next = after.to_vec();
    if cut {
        changes.removed.clear();
        let ids = by_id(after);
        let unread = |old: &&Value| !ids.contains_key(id(old));
        next.extend(before.iter().filter(unread).cloned());
    }
    (changes, next)
}

fn id(control: &Value) -> &str {
    control["id"].as_str().unwrap_or_default()
}

/// The first with each ID.
fn by_id(controls: &[Value]) -> HashMap<&str, &Value> {
    let mut ids = HashMap::new();
    for control in controls {
        ids.entry(id(control)).or_insert(control);
    }
    ids
}

pub fn of_controls(before: &[Value], after: &[Value]) -> Changes {
    let mut changes = Changes::default();
    let olds = by_id(before);
    for control in after {
        let Some(old) = olds.get(id(control)) else {
            changes.added.push(for_answer(control.clone()));
            continue;
        };
        if old["bounds"] != control["bounds"] {
            changes.moved.push(control["id"].clone());
        }
        if ["role", "name", "state"]
            .iter()
            .all(|name| old[name] == control[name])
        {
            continue;
        }
        let mut short = Map::new();
        for name in ["id", "role", "name"] {
            short.insert(name.into(), control[name].clone());
        }
        if old["state"] != control["state"] {
            let fields = |state: &Value| match state {
                Value::Null => Some(Map::new()),
                state => state.as_object().cloned(),
            };
            let (mut state, mut was) = (control["state"].clone(), Value::Null);
            if let (Some(mut old), Some(mut new)) = (fields(&old["state"]), fields(&state)) {
                let before = old.clone();
                old.retain(|name, _| !new.contains_key(name));
                new.retain(|name, value| before.get(name) != Some(value));
                (state, was) = (new.into(), old.into());
            }
            for (name, part) in [("state", state), ("was", was)] {
                let empty = part.as_object().is_some_and(Map::is_empty);
                if !empty && !part.is_null() {
                    short.insert(name.into(), part);
                }
            }
        }
        changes.changed.push(for_answer(short.into()));
    }
    let news = by_id(after);
    let gone = |old: &&Value| !news.contains_key(id(old));
    changes.removed = before
        .iter()
        .filter(gone)
        .map(|old| {
            let short = ["id", "role", "name"].map(|name| (name.to_string(), old[name].clone()));
            for_answer(Map::from_iter(short).into())
        })
        .collect();
    changes
}

/// A control as an answer shows it. Checks and comparisons see its whole text.
pub fn for_answer(control: Value) -> Value {
    fn cut(text: &mut Value, most: usize) {
        if let Value::String(text) = text
            && let Some((end, _)) = text.char_indices().nth(most)
        {
            text.truncate(end);
            text.push('…');
        }
    }
    let mut control = without_nulls(control);
    for (name, most) in [("name", 200), ("state", 2000), ("was", 2000)] {
        match control.get_mut(name) {
            Some(Value::Object(fields)) => fields.values_mut().for_each(|field| cut(field, most)),
            Some(text) => cut(text, most),
            None => {}
        }
    }
    control
}

/// Leaves out fields that say nothing, also in a control's state.
pub fn without_nulls(mut value: Value) -> Value {
    if let Some(fields) = value.as_object_mut() {
        if let Some(state) = fields.get_mut("state") {
            *state = without_nulls(state.take());
        }
        fields.retain(|_, value| !value.is_null());
    }
    value
}

/// The area that holds every pixel that differs. `None` if none does. Frames
/// of another size differ everywhere.
pub fn of_frames(before: &Frame, after: &Frame) -> Option<Rect> {
    let [width, height] = after.size();
    if before.size() != after.size() {
        return Some(Rect::new(0, 0, width, height));
    }
    let row = width as usize * 4;
    let rows = before.bgra().chunks(row).zip(after.bgra().chunks(row));
    let (mut left, mut right, mut top, mut bottom) = (width, 0, height, 0);
    for (y, (old, new)) in rows.enumerate().filter(|(_, (old, new))| old != new) {
        let differs = |(old, new): (&[u8], &[u8])| old != new;
        let mut pixels = old.chunks(4).zip(new.chunks(4));
        let first = pixels.position(differs).unwrap_or(0) as u32;
        let last = old.chunks(4).zip(new.chunks(4)).rposition(differs);
        left = left.min(first);
        right = right.max(last.unwrap_or(0) as u32 + 1);
        top = top.min(y as u32);
        bottom = y as u32 + 1;
    }
    (right > 0).then(|| Rect::new(left as i32, top as i32, right - left, bottom - top))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn control_changes_are_short() {
        let control = |id: &str, x: u32, state: Value| json!({ "id": id, "role": "button", "name": id, "bounds": { "x": x }, "state": state });
        let before = [
            control(
                "a",
                0,
                json!({ "on": false, "dark": false, "focused": true }),
            ),
            control("b", 0, Value::Null),
            control("c", 0, Value::Null),
        ];
        let after = [
            control("a", 5, json!({ "on": true, "dark": false })),
            control("b", 5, Value::Null),
            control("d", 0, Value::Null),
        ];
        assert_eq!(
            of_controls(&before, &after),
            Changes {
                added: vec![
                    json!({ "id": "d", "role": "button", "name": "d", "bounds": { "x": 0 } })
                ],
                changed: vec![
                    json!({ "id": "a", "role": "button", "name": "a", "state": { "on": true }, "was": { "focused": true } })
                ],
                removed: vec![json!({ "id": "c", "role": "button", "name": "c" })],
                moved: vec![json!("a"), json!("b")],
            }
        );
        assert!(of_controls(&after, &after).is_empty());
    }

    #[test]
    fn long_texts_are_compared_whole_and_shown_cut() {
        let control = |end: &str| {
            let value = "ü".repeat(3000) + end;
            json!({ "id": "a", "role": "edit", "name": "n".repeat(300), "state": { "value": value } })
        };
        let changes = of_controls(&[control("1")], &[control("2")]);
        let told = &changes.changed[0];
        assert_eq!(told["name"].as_str().unwrap().chars().count(), 201);
        let value = told["state"]["value"].as_str().unwrap();
        assert!(value.chars().count() == 2001 && value.ends_with('…'));
    }

    #[test]
    fn a_cut_list_makes_nothing_gone() {
        let control = |id: &str| json!({ "id": id, "role": "text", "name": id });
        let [a, b, c] = ["a", "b", "c"].map(control);
        let (changes, next) = of_lists(&[a.clone(), b.clone()], &[a.clone(), c.clone()], true);
        assert_eq!(changes.removed, Vec::<Value>::new());
        assert_eq!(changes.added, std::slice::from_ref(&c));
        // A whole list then tells what is gone, and what was unread is not new.
        let (changes, next) = of_lists(&next, &[b.clone(), c.clone()], false);
        assert_eq!((changes.removed, changes.added), (vec![a], vec![]));
        assert_eq!(next, [b, c]);
    }

    #[test]
    fn an_answer_names_the_first_of_many_and_counts_the_rest() {
        let row = |number: usize| json!({ "id": format!("row-{number}"), "role": "text" });
        let rows: Vec<_> = (0..5000).map(row).collect();
        let changes = of_controls(&[], &rows);
        assert_eq!(changes.added.len(), 5000);
        let mut answer = Map::new();
        changes.add_to(&mut answer);
        assert_eq!(answer["added"].as_array().unwrap().len(), MOST);
        assert_eq!(answer["more_added"], 5000 - MOST);
        // Those that are not named have not gone either.
        assert!(of_controls(&rows, &rows).is_empty());
    }

    #[test]
    fn the_changed_area_holds_all_changed_pixels() {
        let frame = |changed: &[(usize, usize)]| {
            let mut pixels = vec![0; 8 * 6 * 4];
            for (x, y) in changed {
                pixels[(y * 8 + x) * 4 + 1] = 1;
            }
            Frame::from_bgra(8, 6, [96.0; 2], pixels).unwrap()
        };
        let area = |changed| of_frames(&frame(&[]), &frame(changed));
        assert_eq!(area(&[]), None);
        assert_eq!(area(&[(7, 5)]), Some(Rect::new(7, 5, 1, 1)));
        assert_eq!(area(&[(5, 1), (2, 3), (3, 3)]), Some(Rect::new(2, 1, 4, 3)));
        let small = Frame::from_bgra(1, 1, [96.0; 2], vec![0; 4]).unwrap();
        assert_eq!(of_frames(&frame(&[]), &small), Some(Rect::new(0, 0, 1, 1)));
    }
}
