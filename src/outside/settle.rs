//! Knowing when the app is ready: it has a window, it takes messages, and
//! two looks in a row show the same.
//!
//! Something that never stops, such as a spinner or a blinking text cursor,
//! would keep that from ever being true. So when changes stay within the
//! same area for a while and nothing new happens, that counts as ready too.
//! The area is remembered, so the next wait is short.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Threading::WaitForInputIdle,
    UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL},
};
use winstage::Result;

use super::{Inner, error, launch, picture, uia::Limits};
use crate::way::Trust;

/// Between two looks.
const PAUSE: Duration = Duration::from_millis(40);
/// Changes that stay in one area this long are taken to go on for ever.
const REPEATS_AFTER: Duration = Duration::from_millis(600);
/// The same for an area that an earlier wait has seen to go on for ever.
const KNOWN_AFTER: Duration = Duration::from_millis(120);

/// What one look at the app saw.
#[derive(PartialEq)]
pub(super) struct Look {
    /// Each window with its place, size and title.
    shape: Vec<(isize, [i32; 4], String)>,
    /// The main window's picture, tile by tile.
    tiles: Vec<u64>,
    width: u32,
    /// What the controls say, when the picture cannot show a change.
    controls: u64,
}

/// Whether the window's thread takes messages now. A call into an app that
/// does not would wait for as long as it hangs.
pub(super) fn answers(hwnd: HWND) -> bool {
    answers_within(hwnd, Duration::from_millis(300))
}

pub(super) fn answers_within(hwnd: HWND, limit: Duration) -> bool {
    let mut result = 0;
    unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            limit.as_millis() as u32,
            Some(&mut result),
        )
        .0 != 0
    }
}

impl Inner {
    fn look(&mut self) -> Option<Look> {
        let found = self.found();
        let main = found.first()?;
        if !answers(main.hwnd) {
            return None;
        }
        let shape = found
            .iter()
            .map(|window| {
                let rect = window.rect;
                (
                    window.hwnd.0 as isize,
                    [rect.left, rect.top, rect.right, rect.bottom],
                    window.title.clone(),
                )
            })
            .collect();
        let raw = picture::capture(main.hwnd).ok()?;
        let blind = picture::judge(&raw, picture::client_area(main.hwnd), &[]) != Trust::Good;
        let mut controls = 0;
        if blind {
            // The picture would look the same whatever the app does.
            let limits = Limits {
                time: Duration::from_millis(600),
                ..Limits::default()
            };
            let tree = self.uia.read(main.hwnd, &limits);
            let mut hasher = DefaultHasher::new();
            for node in &tree.nodes {
                let item = &node.item;
                (
                    &item.name,
                    &item.value,
                    item.rect,
                    item.checked,
                    item.enabled,
                )
                    .hash(&mut hasher);
            }
            controls = hasher.finish();
        }
        Some(Look {
            shape,
            tiles: raw.tiles(),
            width: raw.width,
            controls,
        })
    }

    /// The same, but for where the app never stops changing.
    fn same_but_repeats(&self, then: &Look, now: &Look) -> bool {
        then.shape == now.shape
            && then.controls == now.controls
            && then.tiles.len() == now.tiles.len()
            && (0..now.tiles.len()).all(|tile| {
                then.tiles[tile] == now.tiles[tile] || self.repeats.get(tile) == Some(&true)
            })
    }

    pub(super) fn wait_until_ready(&mut self, limit: Duration) -> Result<bool> {
        let start = Instant::now();
        let left = |start: Instant| limit.saturating_sub(start.elapsed());
        while self.found().is_empty() {
            self.check()?;
            if let Some(code) = launch::exit_code(self.process)
                && launch::pids(self.job).is_empty()
            {
                return Err(error(format!(
                    "The app exited with code {code} before it showed a window. If a copy of \
                     it is already running, it may have handed over to that copy"
                )));
            }
            if left(start).is_zero() {
                self.note_once("no window", "The app has not shown a window yet");
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !self.started {
            // Until the app has read its first messages. Only ever waits at the start.
            let patience = left(start).min(Duration::from_secs(5)).as_millis() as u32;
            unsafe { WaitForInputIdle(self.process, patience) };
            self.started = true;
        }

        let mut before: Option<Look> = None;
        // Nothing was done since the last wait ended: one look tells whether
        // the app is still as it was then.
        if let Some(then) = self.settled.take() {
            match self.look() {
                Some(now) if self.same_but_repeats(&then, &now) => {
                    self.settled = Some(now);
                    return Ok(true);
                }
                now => before = now,
            }
            std::thread::sleep(PAUSE.min(left(start)));
        }
        // The tiles that have changed since the last new thing happened.
        let mut moving: Vec<bool> = Vec::new();
        let mut last_new = Instant::now();
        loop {
            self.check()?;
            let look = self.look();
            let mut ready = false;
            if let (Some(before), Some(look)) = (&before, &look) {
                ready = before == look;
                let same_shape = before.shape == look.shape
                    && before.tiles.len() == look.tiles.len()
                    && before.controls == look.controls;
                if !same_shape || moving.len() != look.tiles.len() {
                    moving = vec![false; look.tiles.len()];
                    last_new = Instant::now();
                }
                for (tile, moved) in moving.iter_mut().enumerate() {
                    if before.tiles[tile] != look.tiles[tile] && !*moved {
                        *moved = true;
                        if self.repeats.get(tile) != Some(&true) {
                            last_new = Instant::now();
                        }
                    }
                }
                // What only moves where it has always moved needs no long watch.
                let known = self.repeats.len() == moving.len()
                    && moving
                        .iter()
                        .zip(&self.repeats)
                        .all(|(now, then)| !now || *then);
                let patience = if known { KNOWN_AFTER } else { REPEATS_AFTER };
                if !ready && same_shape && last_new.elapsed() >= patience {
                    let tiles: Vec<usize> =
                        (0..moving.len()).filter(|&tile| moving[tile]).collect();
                    if let Some(area) = picture::tile_bounds(&tiles, look.width) {
                        self.note_once(
                            "repeats",
                            format!(
                                "Part of the window keeps changing (x {}, y {}, {}x{}): an \
                                 animation or a text cursor. winstage does not wait for it to stop",
                                area.x, area.y, area.width, area.height
                            ),
                        );
                    }
                    if !known {
                        if self.repeats.len() != moving.len() {
                            self.repeats = vec![false; moving.len()];
                        }
                        for (then, now) in self.repeats.iter_mut().zip(&moving) {
                            *then |= now;
                        }
                    }
                    ready = true;
                }
            }
            if ready {
                self.settled = look;
                return Ok(true);
            }
            if look.is_none() {
                moving.clear();
            }
            before = look;
            let rest = left(start);
            if rest.is_zero() {
                if before.is_none() {
                    self.note_once("hung", "The app does not answer");
                }
                return Ok(false);
            }
            std::thread::sleep(PAUSE.min(rest));
        }
    }
}
