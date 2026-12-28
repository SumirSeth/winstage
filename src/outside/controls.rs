//! From the raw tree to the list an agent reads: what can be used or read,
//! under short IDs, without the wrappers that only lay things out.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use winstage::{Control, Rect};

use super::uia::Item;
use crate::checks::near;

const BUTTON: i32 = 50000;
const CALENDAR: i32 = 50001;
const CHECKBOX: i32 = 50002;
const COMBOBOX: i32 = 50003;
const EDIT: i32 = 50004;
const LINK: i32 = 50005;
const IMAGE: i32 = 50006;
pub const LIST_ITEM: i32 = 50007;
const LIST: i32 = 50008;
const MENU: i32 = 50009;
const MENU_BAR: i32 = 50010;
pub const MENU_ITEM: i32 = 50011;
const PROGRESS: i32 = 50012;
const RADIO: i32 = 50013;
const SCROLL_BAR: i32 = 50014;
const SLIDER: i32 = 50015;
const SPINNER: i32 = 50016;
const TAB_ITEM: i32 = 50019;
const TEXT: i32 = 50020;
const TOOLTIP: i32 = 50022;
const TREE: i32 = 50023;
const TREE_ITEM: i32 = 50024;
const CUSTOM: i32 = 50025;
const GROUP: i32 = 50026;
const GRID: i32 = 50028;
pub const DATA_ITEM: i32 = 50029;
const DOCUMENT: i32 = 50030;
const SPLIT_BUTTON: i32 = 50031;
const PANE: i32 = 50033;
const HEADER_ITEM: i32 = 50035;
const TABLE: i32 = 50036;
const TITLE_BAR: i32 = 50037;

fn role(kind: i32) -> &'static str {
    match kind {
        BUTTON => "button",
        CALENDAR => "calendar",
        CHECKBOX => "checkbox",
        COMBOBOX => "combobox",
        EDIT => "edit",
        LINK => "link",
        IMAGE => "image",
        LIST_ITEM => "listitem",
        MENU_ITEM => "menuitem",
        PROGRESS => "progress",
        RADIO => "radio",
        SLIDER => "slider",
        SPINNER => "spinner",
        TAB_ITEM => "tab",
        TEXT => "text",
        TOOLTIP => "tooltip",
        TREE_ITEM => "treeitem",
        GROUP => "group",
        DATA_ITEM => "row",
        DOCUMENT => "document",
        SPLIT_BUTTON => "button",
        PANE => "pane",
        HEADER_ITEM => "column",
        _ => "custom",
    }
}

/// A control that an agent uses as one thing, whatever it is made of.
fn is_whole(kind: i32) -> bool {
    matches!(
        kind,
        BUTTON
            | CHECKBOX
            | COMBOBOX
            | EDIT
            | LINK
            | LIST_ITEM
            | MENU_ITEM
            | RADIO
            | TAB_ITEM
            | TREE_ITEM
            | DATA_ITEM
            | SPLIT_BUTTON
            | HEADER_ITEM
    )
}

/// Without line ends and the spaces around them.
fn tidy(text: &str) -> String {
    let mut tidy = String::new();
    for word in text.split_whitespace() {
        if !tidy.is_empty() {
            tidy.push(' ');
        }
        tidy.push_str(word);
    }
    tidy
}

/// One entry of the list, before it has its ID.
pub struct Draft {
    /// Which item it was made from.
    pub item: usize,
    /// The row that it is or that it is in.
    pub row: Option<usize>,
    role: &'static str,
    name: String,
    bounds: Rect,
    state: Map<String, Value>,
}

impl Draft {
    /// For items that stand behind `count` others from now on.
    pub fn move_by(&mut self, count: usize) {
        self.item += count;
        self.row = self.row.map(|row| row + count);
    }

    /// Notes that scrolling shows the rest of it, if the edge of the window
    /// `[left, top, right, bottom]` cuts it.
    pub fn note_scroll(&mut self, items: &[Item], window: [i32; 4]) {
        if scrolls_out(items, self.item, window) {
            self.state.insert("scroll_for_rest".into(), json!(true));
        }
    }
}

/// Marks the control that has the focus by what Windows says: the one that is
/// the window `focus`, or that has it in it, as a combo box has its text box.
/// UI Automation often names none for an app that is not in front.
pub fn mark_focus(items: &[Item], drafts: &mut [Draft], focus: isize) {
    if focus == 0
        || drafts
            .iter()
            .any(|draft| draft.state.contains_key("focused"))
    {
        return;
    }
    let mut place = items.iter().position(|item| item.hwnd == focus);
    while let Some(index) = place {
        if let Some(draft) = drafts.iter_mut().find(|draft| draft.item == index) {
            if !matches!(draft.role, "group" | "text" | "image") {
                draft.state.insert("focused".into(), json!(true));
            }
            return;
        }
        place = items[index].parent.filter(|&parent| parent < index);
    }
}

/// Whether an item crosses the edge of the window because what holds it
/// scrolls. That lies within the window itself. A layout that is too large
/// for its window has no such thing around it.
fn scrolls_out(items: &[Item], index: usize, window: [i32; 4]) -> bool {
    let within = |rect: [i32; 4]| {
        rect[0] >= window[0] - 2
            && rect[1] >= window[1] - 2
            && rect[2] <= window[2] + 2
            && rect[3] <= window[3] + 2
    };
    if within(items[index].rect) {
        return false;
    }
    let scrolls = |index: usize| {
        let item = &items[index];
        matches!(item.kind, LIST | TREE | GRID | TABLE | DOCUMENT)
            || item.class.to_ascii_lowercase().contains("scroll")
            || items
                .iter()
                .any(|item| item.kind == SCROLL_BAR && item.parent == Some(index))
    };
    let up = |&index: &usize| items[index].parent.filter(|&parent| parent < index);
    std::iter::successors(up(&index), up)
        .any(|around| within(items[around].rect) && scrolls(around))
}

/// The window of the open menu that a menu entry stands in. WinForms may tell
/// the entries only below the entry of the menu bar, and calls those off screen
/// that lie outside the bar.
pub fn open_menu(items: &[Item], entry: &Item) -> Option<isize> {
    if entry.kind != MENU_ITEM {
        return None;
    }
    let [left, top, right, bottom] = entry.rect;
    let around = |menu: &&Item| {
        let rect = menu.rect;
        rect[0] <= left && rect[1] <= top && right <= rect[2] && bottom <= rect[3]
    };
    let open = |menu: &&Item| menu.kind == MENU && menu.hwnd != 0 && !menu.offscreen;
    items.iter().filter(open).find(around).map(|menu| menu.hwnd)
}

/// The items worth listing, in reading order. `origin` is the top left
/// corner of the window's picture on the desktop, and `window` its handle
/// unless it is the main window. `others` are the app's other windows:
/// UI Automation puts a dialog below its owner too, and it is listed once.
pub fn choose(
    items: &[Item],
    origin: [i32; 2],
    window: Option<isize>,
    others: &[isize],
) -> Vec<Draft> {
    // Most elements of a window that is not on a screen may call themselves
    // off screen. Then the flag says nothing.
    let off = items.iter().filter(|item| item.offscreen).count();
    let trust_offscreen = off * 2 < items.len().max(1);

    let mut skipped = vec![false; items.len()];
    let mut kept = vec![false; items.len()];
    let mut holds_kept = vec![false; items.len()];
    // In a combo box that is closed.
    let mut closed = vec![false; items.len()];
    // In the list of a closed combo box that is told beside it, without a
    // place of its own. Other toolkits give no place to a list that shows.
    let mut placeless = vec![false; items.len()];
    let mut beside_closed = vec![false; items.len()];
    for item in items {
        if let Some(parent) = item.parent
            && item.kind == COMBOBOX
            && item.expanded == Some(0)
        {
            beside_closed[parent] = true;
        }
    }
    for (index, item) in items.iter().enumerate() {
        let parent = item.parent.filter(|&parent| parent < index);
        let in_closed = parent.is_some_and(|parent| closed[parent]);
        closed[index] = in_closed || (item.kind == COMBOBOX && item.expanded == Some(0));
        let empty = item.rect[2] <= item.rect[0] || item.rect[3] <= item.rect[1];
        let in_placeless = parent.is_some_and(|parent| placeless[parent]);
        placeless[index] = in_placeless
            || (item.kind == LIST && empty && parent.is_some_and(|parent| beside_closed[parent]));
        // The window's own frame, and what only moves the view.
        let frame = matches!(item.kind, TITLE_BAR | SCROLL_BAR)
            || (item.kind == MENU_BAR && item.automation_id == "SystemMenuBar");
        let other = index > 0 && item.hwnd != 0 && others.contains(&item.hwnd);
        skipped[index] = frame || other || parent.is_some_and(|parent| skipped[parent]);
        if skipped[index] || item.kind == DOCUMENT {
            continue;
        }
        let name = item.name.trim();
        let [left, top, right, bottom] = item.rect;
        let off = trust_offscreen && item.offscreen && open_menu(items, item).is_none();
        let unseen = right <= left || bottom <= top || off;
        if (unseen || in_placeless) && !item.focused {
            continue;
        }
        // Some toolkits give the choices of a closed list a place all the same.
        if in_closed && matches!(item.kind, LIST | LIST_ITEM | TEXT | IMAGE) {
            continue;
        }
        let whole = parent.and_then(|parent| nearest_kept(items, &kept, parent));
        kept[index] = match item.kind {
            // The arrow of a combo box is part of it.
            BUTTON if whole.is_some_and(|whole| items[whole].kind == COMBOBOX) => false,
            // The first cell of a row says its name once more.
            EDIT | TEXT | IMAGE
                if whole.is_some_and(|whole| {
                    matches!(items[whole].kind, LIST_ITEM | DATA_ITEM | TREE_ITEM)
                        && !name.is_empty()
                        && items[whole].name.trim() == name
                }) =>
            {
                false
            }
            kind if is_whole(kind) => true,
            CALENDAR | PROGRESS | SLIDER | SPINNER => true,
            TEXT | IMAGE | TOOLTIP => {
                // Not once more what the control around it already says.
                let said = whole.is_some_and(|whole| {
                    let whole = &items[whole];
                    is_whole(whole.kind)
                        && (whole.name.contains(name)
                            || whole.value.as_deref().is_some_and(|value| value == name))
                });
                !name.is_empty() && !said
            }
            GROUP => {
                // A box with a caption drawn around other controls.
                let class = item.class.to_ascii_lowercase();
                !name.is_empty()
                    && (class.contains("button") || class.contains("groupbox") || item.invocable)
            }
            CUSTOM | PANE => !name.is_empty() && (item.invocable || item.focusable),
            _ => false,
        };
        if kept[index] {
            mark(items, &mut holds_kept, index);
        }
    }
    // A document is a control when it is where the text goes, and a wrapper
    // when it holds a page of controls.
    for (index, item) in items.iter().enumerate() {
        if item.kind == DOCUMENT && !skipped[index] && !holds_kept[index] {
            let [left, top, right, bottom] = item.rect;
            kept[index] = right > left
                && bottom > top
                && (item.focusable || item.value.is_some() || !item.name.trim().is_empty());
        }
    }

    let mut drafts = Vec::new();
    let mut rows: Vec<Option<usize>> = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        rows.push(match item.kind {
            LIST_ITEM | DATA_ITEM | TREE_ITEM => Some(index),
            _ => {
                let parent = item.parent.filter(|&parent| parent < index);
                parent.and_then(|parent| rows[parent])
            }
        });
        if !kept[index] {
            continue;
        }
        let [left, top, right, bottom] = item.rect;
        let mut state = Map::new();
        let name = tidy(&item.name);
        if item.password {
            state.insert("password".into(), json!(true));
        } else if let Some(value) = &item.value {
            let holds_text = matches!(item.kind, EDIT | COMBOBOX | DOCUMENT | SPINNER);
            if holds_text || (!value.is_empty() && tidy(value) != name) {
                state.insert("value".into(), json!(value.replace("\r\n", "\n")));
            }
        } else if let Some(range) = item.range {
            state.insert("value".into(), json!(range));
        }
        if item.read_only && item.kind == EDIT {
            state.insert("readonly".into(), json!(true));
        }
        match item.checked {
            Some(0) => state.insert("checked".into(), json!(false)),
            Some(1) => state.insert("checked".into(), json!(true)),
            Some(_) => state.insert("checked".into(), json!("mixed")),
            None => None,
        };
        if item.selected == Some(true) {
            state.insert("selected".into(), json!(true));
        }
        match item.expanded {
            Some(0) => state.insert("expanded".into(), json!(false)),
            Some(1 | 2) => state.insert("expanded".into(), json!(true)),
            _ => None,
        };
        if item.focused {
            state.insert("focused".into(), json!(true));
        }
        if !item.enabled {
            state.insert("enabled".into(), json!(false));
        }
        if trust_offscreen && item.offscreen && open_menu(items, item).is_none() {
            state.insert("offscreen".into(), json!(true));
        }
        if let Some(window) = window {
            state.insert("window".into(), json!(window));
        }
        drafts.push(Draft {
            item: index,
            row: rows[index],
            role: role(item.kind),
            name,
            bounds: Rect::new(
                left - origin[0],
                top - origin[1],
                (right - left).max(0) as u32,
                (bottom - top).max(0) as u32,
            ),
            state,
        });
    }
    drafts
}

fn nearest_kept(items: &[Item], kept: &[bool], mut index: usize) -> Option<usize> {
    loop {
        if kept[index] {
            return Some(index);
        }
        index = items[index].parent.filter(|&parent| parent < index)?;
    }
}

fn mark(items: &[Item], holds_kept: &mut [bool], index: usize) {
    let mut parent = items[index].parent;
    while let Some(index) = parent.filter(|&index| !holds_kept[index]) {
        holds_kept[index] = true;
        parent = items[index].parent.filter(|&parent| parent < index);
    }
}

/// An automation ID that reads as a name a developer gave: used as it is.
fn given_id(id: &str) -> bool {
    // Windows itself counts the rows of its lists this way.
    (1..=32).contains(&id.len())
        && !["ListViewItem-", "ListViewSubItem-"]
            .iter()
            .any(|own| id.starts_with(own))
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "_-.".contains(ch))
        && !id.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
}

/// A few words of a name, as an ID.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    // The point in a number stays, so that rows with prices can be told apart.
    let letters: Vec<char> = name.chars().collect();
    let digit = |at: usize| letters.get(at).is_some_and(char::is_ascii_digit);
    let plain: String = (0..letters.len())
        .map(|at| match letters[at] {
            letter if letter.is_alphanumeric() => letter,
            '.' | ',' if at > 0 && digit(at - 1) && digit(at + 1) => '.',
            _ => ' ',
        })
        .collect();
    for (count, word) in plain.split_whitespace().enumerate() {
        if count == 4 || slug.chars().count() + word.chars().count() > 24 {
            break;
        }
        if count > 0 {
            slug.push('-');
        }
        slug.extend(word.chars().flat_map(char::to_lowercase));
    }
    slug
}

/// Gives each control its ID, and the same one each time while it lives.
#[derive(Default)]
pub struct Names {
    /// And the name of the row it is in. A list may use the same elements for
    /// other rows once some have come or gone. Then the IDs are not theirs.
    known: HashMap<Vec<i32>, (String, Option<String>)>,
}

impl Names {
    /// The controls with their IDs. `items` are what the drafts were made from.
    pub fn assign(&mut self, drafts: Vec<Draft>, items: &[&Item]) -> Vec<Control> {
        let row_of = |draft: &Draft| draft.row.map(|row| items[row].name.clone());
        // And what each is, which has the ID.
        let mut taken: HashMap<String, &str> = HashMap::new();
        let mut ids: Vec<Option<String>> = Vec::with_capacity(drafts.len());
        // First those that have an ID from before.
        for draft in &drafts {
            let runtime = &items[draft.item].runtime;
            let id = (!runtime.is_empty())
                .then(|| self.known.get(runtime))
                .flatten()
                .filter(|(_, row)| *row == row_of(draft))
                .map(|(id, _)| id)
                .filter(|id| !taken.contains_key(*id))
                .cloned();
            if let Some(id) = &id {
                taken.insert(id.clone(), draft.role);
            }
            ids.push(id);
        }
        // Then the new ones. What can be used takes its ID before a text, an
        // image or a column with the same name does, and a name that the
        // developer gave before one that is made from what the control says.
        let mut new: Vec<usize> = (0..drafts.len())
            .filter(|&index| ids[index].is_none())
            .collect();
        new.sort_by_key(|&index| {
            let draft = &drafts[index];
            (
                matches!(draft.role, "text" | "image" | "column"),
                !given_id(&items[draft.item].automation_id),
            )
        });
        let mut numbers = HashMap::new();
        for index in new {
            let draft = &drafts[index];
            let item = items[draft.item];
            let mut base = if given_id(&item.automation_id) {
                item.automation_id.clone()
            } else {
                slug(&draft.name)
            };
            if base.is_empty() {
                base = draft.role.into();
            }
            // A field and its label: the ID says which is which. A number tells
            // apart only those of one kind.
            if taken.get(&base).is_some_and(|other| *other != draft.role) {
                base = format!("{base}-{}", draft.role);
            }
            // Counts on from the last with this name: there may be thousands.
            let number = numbers.entry(base.clone()).or_insert(0_usize);
            let id = loop {
                *number += 1;
                let id = match *number {
                    1 => base.clone(),
                    number => format!("{base}-{number}"),
                };
                if !taken.contains_key(&id) {
                    taken.insert(id.clone(), draft.role);
                    break id;
                }
            };
            ids[index] = Some(id);
        }
        let mut known = HashMap::new();
        let mut controls = Vec::with_capacity(drafts.len());
        for (draft, id) in drafts.into_iter().zip(ids) {
            let item = items[draft.item];
            let id = id.unwrap_or_default();
            if !item.runtime.is_empty() {
                known.insert(item.runtime.clone(), (id.clone(), row_of(&draft)));
            }
            let mut state = draft.state;
            if given_id(&item.automation_id) && item.automation_id != id {
                state.insert("automation_id".into(), json!(item.automation_id));
            }
            let state = if state.is_empty() {
                Value::Null
            } else {
                Value::Object(state)
            };
            controls.push(Control::new(id, draft.role, draft.name, draft.bounds).state(state));
        }
        // Controls that are gone give up their IDs.
        self.known = known;
        controls
    }
}

/// Which control `wanted` means: by ID, by automation ID, or by its name
/// when only one control has it.
pub fn find(controls: &[Control], wanted: &str) -> Result<usize, String> {
    if let Some(index) = controls.iter().position(|control| control.id == wanted) {
        return Ok(index);
    }
    let by = |matches: &dyn Fn(&Control) -> bool| -> Vec<usize> {
        (0..controls.len())
            .filter(|&index| matches(&controls[index]))
            .collect()
    };
    let lower = wanted.to_lowercase();
    let tries: [&dyn Fn(&Control) -> bool; 3] = [
        &|control| control.state["automation_id"] == wanted,
        &|control| control.name == wanted,
        &|control| control.name.to_lowercase() == lower,
    ];
    for matches in tries {
        match by(matches).as_slice() {
            [] => {}
            [index] => return Ok(*index),
            several => {
                let ids: Vec<_> = several
                    .iter()
                    .take(6)
                    .map(|&index| controls[index].id.as_str())
                    .collect();
                return Err(format!(
                    "{} controls match {wanted:?}. Use an ID: {}",
                    several.len(),
                    ids.join(", ")
                ));
            }
        }
    }
    Err(missing(controls, wanted))
}

/// How much `wanted` is like an ID or a name, from 0 to 1. Signs and capitals
/// do not count: `New` is nearly `New...`.
fn alike(wanted: &str, text: &str) -> f64 {
    let plain = |text: &str| -> String {
        let letters = text.chars().filter(|letter| letter.is_alphanumeric());
        letters.flat_map(char::to_lowercase).collect()
    };
    let (wanted, text) = (plain(wanted), plain(text));
    let shorter = wanted.chars().count().min(text.chars().count());
    if wanted.is_empty() || text.is_empty() {
        0.0
    } else if wanted == text {
        1.0
    } else if text.contains(&wanted) || (shorter >= 3 && wanted.contains(&text)) {
        0.9
    } else {
        near::likeness(&wanted, &text).min(near::likeness(&text, &wanted))
    }
}

/// Says what was probably meant, or which controls there are instead. In a run,
/// the app is gone by the time this is read, so nobody can look again.
pub fn missing(controls: &[Control], wanted: &str) -> String {
    let mut near: Vec<_> = controls
        .iter()
        .map(|control| {
            let given = control.state["automation_id"].as_str().unwrap_or_default();
            let texts = [control.id.as_str(), control.name.as_str(), given];
            let likeness = texts.map(|text| alike(wanted, text));
            (likeness.into_iter().fold(0.0, f64::max), control)
        })
        .filter(|(likeness, _)| *likeness >= 0.6)
        .collect();
    near.sort_by(|a, b| b.0.total_cmp(&a.0));
    if !near.is_empty() {
        let told = near.iter().take(5).map(|(_, control)| {
            match control.name.is_empty() || control.name.to_lowercase() == control.id {
                true => control.id.clone(),
                false => format!("{} {}", control.id, near::quoted(&control.name)),
            }
        });
        let told: Vec<_> = told.collect();
        return format!("no control {wanted:?}. Did you mean {}?", told.join(", "));
    }
    const MOST: usize = 8;
    let ids: Vec<_> = controls
        .iter()
        .take(MOST)
        .map(|control| control.id.as_str())
        .collect();
    match controls.len() {
        0 => format!("no control {wanted:?}. The app shows no controls"),
        count if count > MOST => format!(
            "no control {wanted:?}. There are {} and {} more",
            ids.join(", "),
            count - MOST
        ),
        _ => format!("no control {wanted:?}. There are {}", ids.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: i32, name: &str, parent: Option<usize>) -> Item {
        Item {
            kind,
            name: name.into(),
            rect: [100, 100, 180, 124],
            enabled: true,
            parent,
            ..Default::default()
        }
    }

    fn listed(items: &[Item]) -> Vec<Control> {
        let drafts = choose(items, [90, 80], None, &[]);
        let items: Vec<_> = items.iter().collect();
        Names::default().assign(drafts, &items)
    }

    fn brief(controls: &[Control]) -> Vec<String> {
        controls
            .iter()
            .map(|control| format!("{} {} {:?}", control.id, control.role, control.name))
            .collect()
    }

    const WINDOW: i32 = 50032;

    #[test]
    fn wrappers_go_and_what_can_be_used_or_read_stays() {
        let mut items = vec![
            item(WINDOW, "App", None),
            item(TITLE_BAR, "", Some(0)),
            item(BUTTON, "Close", Some(1)),
            item(PANE, "", Some(0)),
            item(BUTTON, "Save file", Some(3)),
            item(TEXT, "Save file", Some(4)),
            item(TEXT, "Ready", Some(3)),
            item(TEXT, "  ", Some(3)),
            item(EDIT, "", Some(3)),
            item(SCROLL_BAR, "Vertical", Some(3)),
            item(BUTTON, "Line down", Some(9)),
            item(GROUP, "", Some(0)),
            item(CHECKBOX, "Wrap", Some(11)),
            item(MENU_BAR, "System", Some(0)),
            item(MENU_ITEM, "System", Some(13)),
            item(PANE, "Canvas", Some(0)),
            item(COMBOBOX, "Size", Some(3)),
            item(BUTTON, "Open", Some(16)),
        ];
        items[8].value = Some("typed".into());
        items[12].checked = Some(1);
        items[13].automation_id = "SystemMenuBar".into();
        let controls = listed(&items);
        assert_eq!(
            brief(&controls),
            [
                "save-file button \"Save file\"",
                "ready text \"Ready\"",
                "edit edit \"\"",
                "wrap checkbox \"Wrap\"",
                "size combobox \"Size\"",
            ]
        );
        assert_eq!(controls[0].bounds, Rect::new(10, 20, 80, 24));
        assert_eq!(controls[0].state, Value::Null);
        assert_eq!(controls[2].state, json!({ "value": "typed" }));
        assert_eq!(controls[3].state, json!({ "checked": true }));
    }

    #[test]
    fn a_row_of_a_page_that_scrolls_is_told_from_one_without_room() {
        let window = [100, 100, 500, 400];
        let mut items = vec![
            item(WINDOW, "App", None),
            item(PANE, "", Some(0)),
            item(BUTTON, "Row", Some(1)),
        ];
        items[0].rect = window;
        items[1].rect = [100, 150, 500, 400];
        items[2].rect = [120, 380, 480, 420];
        assert!(!scrolls_out(&items, 2, window));
        items[1].class = "ScrollViewer".into();
        assert!(scrolls_out(&items, 2, window));
        // It reaches out of the window itself, so no scrolling shows its end.
        items[1].rect[3] = 450;
        assert!(!scrolls_out(&items, 2, window));
        // Known by its scroll bar.
        items[1].rect[3] = 400;
        items[1].class.clear();
        items.push(item(SCROLL_BAR, "", Some(1)));
        assert!(scrolls_out(&items, 2, window));
        // Nothing is cut.
        items[2].rect[3] = 400;
        assert!(!scrolls_out(&items, 2, window));
    }

    #[test]
    fn a_dialog_below_its_owner_is_left_to_its_own_list() {
        let mut dialog = item(WINDOW, "Confirm", Some(0));
        dialog.hwnd = 77;
        let items = [
            item(WINDOW, "App", None),
            dialog,
            item(BUTTON, "OK", Some(1)),
            item(BUTTON, "Save", Some(0)),
        ];
        let ids = |others: &[isize]| -> Vec<String> {
            let drafts = choose(&items, [0, 0], None, others);
            drafts.iter().map(|draft| draft.name.clone()).collect()
        };
        assert_eq!(ids(&[]), ["OK", "Save"]);
        assert_eq!(ids(&[77]), ["Save"]);
    }

    #[test]
    fn state_has_only_what_differs_from_the_usual() {
        let mut button = item(BUTTON, "Go", None);
        button.enabled = false;
        button.focused = true;
        let mut radio = item(RADIO, "On", None);
        radio.selected = Some(true);
        let mut off = item(RADIO, "Off", None);
        off.selected = Some(false);
        let mut secret = item(EDIT, "Password", None);
        secret.password = true;
        secret.value = Some("hunter2".into());
        let mut combo = item(COMBOBOX, "Size", None);
        combo.expanded = Some(0);
        combo.value = Some("Large".into());
        let mut bar = item(PROGRESS, "", None);
        bar.range = Some(40.0);
        let controls = listed(&[button, radio, off, secret, combo, bar]);
        assert_eq!(
            controls[0].state,
            json!({ "focused": true, "enabled": false })
        );
        assert_eq!(controls[1].state, json!({ "selected": true }));
        assert_eq!(controls[2].state, Value::Null);
        assert_eq!(controls[3].state, json!({ "password": true }));
        assert_eq!(
            controls[4].state,
            json!({ "value": "Large", "expanded": false })
        );
        assert_eq!(controls[5].state, json!({ "value": 40.0 }));
    }

    #[test]
    fn what_cannot_be_seen_is_left_out() {
        let mut hidden = item(BUTTON, "Hidden", None);
        hidden.offscreen = true;
        let mut empty = item(BUTTON, "Empty", None);
        empty.rect = [0, 0, 0, 0];
        let mut focused = item(EDIT, "Far", None);
        focused.offscreen = true;
        focused.focused = true;
        let shown = [
            item(BUTTON, "A", None),
            item(BUTTON, "B", None),
            item(BUTTON, "C", None),
        ];
        let mut items = vec![hidden, empty, focused];
        items.extend(shown);
        assert_eq!(
            brief(&listed(&items)),
            [
                "far edit \"Far\"",
                "a button \"A\"",
                "b button \"B\"",
                "c button \"C\""
            ]
        );
        // On a desktop that is never shown, every element may say it is off
        // screen. Then all of them are listed.
        for item in &mut items {
            item.offscreen = true;
        }
        assert_eq!(listed(&items).len(), 5);
    }

    #[test]
    fn thousands_with_one_name_get_their_ids_quickly() {
        let mut items = vec![item(BUTTON, "Row", None); 6000];
        items[10].name = "Row 2".into();
        let start = std::time::Instant::now();
        let controls = listed(&items);
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
        let ids: std::collections::HashSet<_> =
            controls.iter().map(|control| &control.id).collect();
        assert_eq!(ids.len(), 6000);
        let first = [0, 1, 10].map(|index| controls[index].id.as_str());
        assert_eq!(first, ["row", "row-2", "row-2-2"]);
    }

    #[test]
    fn an_entry_of_an_open_menu_is_listed_although_it_calls_itself_off_screen() {
        // As WinForms tells it: the window of the menu is empty.
        let mut menu = item(MENU, "FileDropDown", None);
        menu.rect = [0, 40, 100, 88];
        menu.hwnd = 7;
        let mut file = item(MENU_ITEM, "File", None);
        file.rect = [0, 20, 40, 40];
        let mut mark = item(MENU_ITEM, "Mark", Some(1));
        mark.rect = [0, 42, 100, 64];
        let mut count = item(MENU_ITEM, "Count", Some(1));
        count.rect = [0, 64, 100, 86];
        count.offscreen = true;
        let mut far = item(MENU_ITEM, "Far", Some(1));
        far.rect = [0, 200, 100, 222];
        far.offscreen = true;
        let items = [menu, file, mark, count, far];
        assert_eq!(open_menu(&items, &items[3]), Some(7));
        assert_eq!(open_menu(&items, &items[1]), None);
        let controls = listed(&items);
        assert_eq!(
            brief(&controls),
            [
                "file menuitem \"File\"",
                "mark menuitem \"Mark\"",
                "count menuitem \"Count\""
            ]
        );
        assert_eq!(controls[2].state.get("offscreen"), None);
    }

    #[test]
    fn a_document_is_listed_when_it_is_the_text_and_not_when_it_wraps_a_page() {
        let mut editor = item(DOCUMENT, "Text editor", None);
        editor.value = Some("hello\r\nworld".into());
        let controls = listed(&[editor]);
        assert_eq!(brief(&controls), ["text-editor document \"Text editor\""]);
        assert_eq!(controls[0].state, json!({ "value": "hello\nworld" }));

        let page = [
            item(DOCUMENT, "Page", None),
            item(LINK, "Home", Some(0)),
            item(TEXT, "Home", Some(1)),
        ];
        assert_eq!(brief(&listed(&page)), ["home link \"Home\""]);
    }

    #[test]
    fn ids_are_short_unique_and_stay_while_the_control_lives() {
        let mut items = vec![
            item(BUTTON, "OK", None),
            item(BUTTON, "OK", None),
            item(EDIT, "", None),
            item(BUTTON, "Don't save the changes now, please", None),
            item(EDIT, "", None),
        ];
        for (number, item) in items.iter_mut().enumerate() {
            item.runtime = vec![42, number as i32];
        }
        items[2].automation_id = "userName".into();
        items[4].automation_id = "1002".into();
        let mut names = Names::default();
        let ids = |names: &mut Names, items: &[Item]| -> Vec<String> {
            let drafts = choose(items, [0, 0], None, &[]);
            let items: Vec<_> = items.iter().collect();
            names
                .assign(drafts, &items)
                .into_iter()
                .map(|control| control.id)
                .collect()
        };
        assert_eq!(
            ids(&mut names, &items),
            ["ok", "ok-2", "userName", "don-t-save-the", "edit"]
        );
        // The first button goes. The second keeps its ID.
        items.remove(0);
        assert_eq!(ids(&mut names, &items)[0], "ok-2");
        // A new one may take the ID that became free.
        let mut new = item(BUTTON, "OK", None);
        new.runtime = vec![42, 99];
        items.insert(0, new);
        assert_eq!(ids(&mut names, &items)[..2], ["ok", "ok-2"]);
    }

    #[test]
    fn a_row_takes_its_id_along_when_the_rows_move_up() {
        let list = |rows: &[&str]| -> Vec<Item> {
            let mut items = Vec::new();
            for (number, row) in rows.iter().enumerate() {
                let parent = items.len();
                items.push(item(LIST_ITEM, row, None));
                items.push(item(BUTTON, "Remove", Some(parent)));
                // Windows counts the rows of its lists: the first stays the first.
                items[parent].runtime = vec![42, number as i32];
                items[parent + 1].runtime = vec![42, number as i32, 1];
            }
            items
        };
        let mut names = Names::default();
        let mut ids = |rows: &[&str]| -> Vec<String> {
            let items = list(rows);
            let drafts = choose(&items, [0, 0], None, &[]);
            let controls = names.assign(drafts, &items.iter().collect::<Vec<_>>());
            let rows = controls.into_iter().filter(|one| one.role == "listitem");
            rows.map(|row| format!("{} {}", row.id, row.name)).collect()
        };
        assert_eq!(
            ids(&["Alice", "Bob", "Carol"]),
            ["alice Alice", "bob Bob", "carol Carol"]
        );
        assert_eq!(ids(&["Bob", "Carol"]), ["bob Bob", "carol Carol"]);
    }

    #[test]
    fn long_texts_are_whole() {
        let mut field = item(EDIT, &"word ".repeat(100), None);
        field.value = Some(format!("{}the end", "x".repeat(5000)));
        let controls = listed(&[field]);
        assert!(controls[0].name.len() == 499 && controls[0].name.ends_with("word"));
        let value = controls[0].state["value"].as_str().unwrap();
        assert!(value.ends_with("the end"));
    }

    #[test]
    fn numbers_keep_their_decimals_in_an_id() {
        for (name, id) in [
            ("1 x B = 89.99", "1-x-b-89.99"),
            ("1 x B = 89,50", "1-x-b-89.50"),
            ("Wait... 3. Done.", "wait-3-done"),
        ] {
            assert_eq!(slug(name), id);
        }
    }

    #[test]
    fn the_choices_of_a_list_that_is_not_open_are_left_out() {
        // The list of a closed combo box, told beside it and without a place.
        let mut items = vec![
            item(WINDOW, "App", None),
            item(LIST, "", Some(0)),
            item(LIST_ITEM, "C#", Some(1)),
            item(TEXT, "C#", Some(2)),
            item(COMBOBOX, "Language", Some(0)),
        ];
        items[1].rect = [0, 0, 0, 0];
        items[4].expanded = Some(0);
        assert_eq!(brief(&listed(&items)), ["language combobox \"Language\""]);
        // A list that shows may have no place either: its rows are kept.
        items[4].expanded = Some(1);
        assert_eq!(listed(&items).len(), 2);
    }

    #[test]
    fn a_field_takes_the_short_id_before_its_label() {
        // A form: the label "Item" above the field that is called "Item".
        let mut items = vec![
            item(TEXT, "Item", None),
            item(EDIT, "Item", None),
            item(TEXT, "Quantity", None),
            item(EDIT, "Quantity", None),
            item(BUTTON, "Quantity", None),
        ];
        items[1].automation_id = "item".into();
        let controls = listed(&items);
        assert_eq!(
            brief(&controls),
            [
                "item-text text \"Item\"",
                "item edit \"Item\"",
                "quantity-text text \"Quantity\"",
                "quantity edit \"Quantity\"",
                "quantity-button button \"Quantity\"",
            ]
        );
    }

    #[test]
    fn a_column_a_label_and_a_field_of_one_name_are_told_apart() {
        let named = |kind, runtime| {
            let mut item = item(kind, "Email", None);
            item.automation_id = "email".into();
            item.runtime = vec![runtime];
            item
        };
        let mut items = vec![named(HEADER_ITEM, 1), named(TEXT, 2), named(EDIT, 3)];
        let mut names = Names::default();
        let mut ids = |items: &[Item]| -> Vec<String> {
            let drafts = choose(items, [0, 0], None, &[]);
            let controls = names.assign(drafts, &items.iter().collect::<Vec<_>>());
            controls.into_iter().map(|control| control.id).collect()
        };
        let all = ["email-column", "email-text", "email"];
        assert_eq!(ids(&items), all);
        // They stay when others come and go.
        items.push(named(EDIT, 4));
        assert_eq!(ids(&items)[..3], all);
        assert_eq!(ids(&items)[3], "email-2");
        items.remove(0);
        assert_eq!(ids(&items), ["email-text", "email", "email-2"]);
    }

    #[test]
    fn the_window_that_has_the_keys_marks_the_control() {
        let mut items = vec![
            item(WINDOW, "App", None),
            item(COMBOBOX, "Size", Some(0)),
            item(EDIT, "", Some(1)),
            item(EDIT, "Name", Some(0)),
        ];
        for (number, item) in items.iter_mut().enumerate() {
            item.hwnd = 10 + number as isize;
        }
        let focused = |items: &[Item], focus: isize| -> Vec<String> {
            let mut drafts = choose(items, [0, 0], None, &[]);
            // The text box of a combo box is a part of it.
            drafts.retain(|draft| draft.item != 2);
            mark_focus(items, &mut drafts, focus);
            let has = |draft: &&Draft| draft.state.contains_key("focused");
            let names = drafts.iter().filter(has).map(|draft| draft.name.clone());
            names.collect()
        };
        assert_eq!(focused(&items, 13), ["Name"]);
        assert_eq!(focused(&items, 12), ["Size"]);
        for none in [0, 10, 99] {
            assert!(focused(&items, none).is_empty(), "{none}");
        }
        // What the app says itself counts more.
        items[1].focused = true;
        assert_eq!(focused(&items, 13), ["Size"]);
    }

    #[test]
    fn a_name_that_is_nearly_right_is_suggested() {
        let mut new = item(BUTTON, "New...", None);
        new.automation_id = "new".into();
        let mut items = vec![new, item(BUTTON, "Close", None)];
        assert_eq!(
            missing(&listed(&items), "New"),
            "no control \"New\". Did you mean new \"New...\"?"
        );
        items[0].automation_id = "cmdCreate".into();
        assert_eq!(
            missing(&listed(&items), "New"),
            "no control \"New\". Did you mean cmdCreate \"New...\"?"
        );
        for (wanted, near) in [
            ("Clsoe", "close?"),
            ("create", "cmdCreate"),
            ("new-2", "cmdCreate"),
        ] {
            let told = missing(&listed(&items), wanted);
            assert!(told.contains(&format!("Did you mean {near}")), "{told}");
        }
        assert!(missing(&listed(&items), "Print").contains("There are cmdCreate, close"));
    }

    #[test]
    fn a_control_is_found_by_id_automation_id_or_its_only_name() {
        let mut first = item(BUTTON, "Save", None);
        first.automation_id = "save".into();
        let mut second = item(BUTTON, "Save As", None);
        second.automation_id = "save".into();
        let controls = listed(&[
            first,
            second,
            item(BUTTON, "Open", None),
            item(TEXT, "Open", None),
        ]);
        assert_eq!(find(&controls, "save"), Ok(0));
        assert_eq!(find(&controls, "save-2"), Ok(1));
        assert_eq!(find(&controls, "Save As"), Ok(1));
        assert_eq!(find(&controls, "save as"), Ok(1));
        let several = find(&controls, "Open").unwrap_err();
        assert!(several.contains("open, open-text"), "{several}");
        assert_eq!(
            find(&controls, "nothing").unwrap_err(),
            "no control \"nothing\". There are save, save-2, open, open-text"
        );
        assert_eq!(
            find(&[], "nothing").unwrap_err(),
            "no control \"nothing\". The app shows no controls"
        );
        let many: Vec<_> = (0..10).flat_map(|_| controls.clone()).collect();
        assert!(missing(&many, "nothing").ends_with(" and 32 more"));
    }
}
