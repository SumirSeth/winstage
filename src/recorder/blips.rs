//! The flicker check: pixels that leave the change between the frame before
//! and the frame after for a frame or two, and are not something moving past.
//!
//! One `Stream` checks one window. It keeps only the frames a blip of the
//! longest allowed length needs around it.
//!
//! Frames are compared twice when the window moved or changed size between
//! them: where they sat on screen, and corner on corner. On screen, a window
//! that slides with its content changes every pixel, and a frame that is
//! blank hides in that. Corner on corner, a window that grows around content
//! that stays put on screen does the same. Each view finds what the other
//! cannot see, and each knows the motion the other view takes for granted.

use super::Blip;
use crate::Rect;
use std::{collections::VecDeque, time::Duration};

type Pixel = [u8; 4];

/// Outside its frame a window shows nothing we know of.
const NOTHING: Pixel = [0; 4];

/// How far something may move in one frame and still be found again. The
/// launcher this was tuned on moves 27 pixels a frame at 144 Hz, which is 65
/// at 60 Hz. What moves with its window is found at any speed.
const MOTION_RADIUS: i32 = 72;
const MOTION_SAMPLES: usize = 24;
/// One sample in this many may disagree with a motion.
const MOTION_MISSES: usize = 8;
/// A span whose frames together cover more than this many times its largest
/// frame is a jump, not an animation.
const MAX_SPREAD: usize = 8;

pub(crate) struct Options {
    pub max_frames: usize,
    /// From the first frame of a blip to the first frame after it.
    pub max_time: Duration,
    pub min_pixels: usize,
    pub tolerance: u8,
    /// On screen.
    pub ignore: Vec<Rect>,
}

/// One frame and where its window was on screen.
pub(crate) struct Shot<P> {
    pub index: usize,
    pub time: Duration,
    pub position: [i32; 2],
    pub size: [u32; 2],
    pub pixels: P,
}

#[derive(Clone, Copy, PartialEq)]
enum Lane {
    /// Frames lie where their window was on screen.
    Screen,
    /// Frames lie with their top left corners together.
    Corner,
}

impl<P: AsRef<[u8]>> Shot<P> {
    fn area(&self, lane: Lane) -> Area {
        match lane {
            Lane::Screen => Area::new(self.position, self.size),
            Lane::Corner => Area::new([0, 0], self.size),
        }
    }

    fn view(&self, lane: Lane) -> View<'_> {
        View {
            area: self.area(lane),
            image: self.pixels.as_ref().as_chunks::<4>().0,
        }
    }
}

/// A rectangle with an exclusive right and bottom edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Area {
    fn new([left, top]: [i32; 2], [width, height]: [u32; 2]) -> Self {
        Self {
            left,
            top,
            right: left.saturating_add_unsigned(width),
            bottom: top.saturating_add_unsigned(height),
        }
    }

    fn of(rect: Rect) -> Self {
        Self::new([rect.x, rect.y], [rect.width, rect.height])
    }

    fn width(self) -> usize {
        (i64::from(self.right) - i64::from(self.left)).max(0) as usize
    }

    fn height(self) -> usize {
        (i64::from(self.bottom) - i64::from(self.top)).max(0) as usize
    }

    fn len(self) -> usize {
        self.width().saturating_mul(self.height())
    }

    fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    fn moved(self, [x, y]: [i32; 2]) -> Self {
        Self {
            left: self.left + x,
            top: self.top + y,
            right: self.right + x,
            bottom: self.bottom + y,
        }
    }

    fn overlap(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    fn index(self, x: i32, y: i32) -> usize {
        (y - self.top) as usize * self.width() + (x - self.left) as usize
    }

    fn point(self, index: usize) -> (i32, i32) {
        let width = self.width();
        (
            self.left + (index % width) as i32,
            self.top + (index / width) as i32,
        )
    }

    fn include(&mut self, x: i32, y: i32) {
        *self = self.union(Self {
            left: x,
            top: y,
            right: x + 1,
            bottom: y + 1,
        });
    }
}

#[derive(Clone, Copy)]
struct View<'a> {
    area: Area,
    image: &'a [Pixel],
}

impl View<'_> {
    fn get(&self, x: i32, y: i32) -> Pixel {
        if self.area.contains(x, y) {
            self.image[self.area.index(x, y)]
        } else {
            NOTHING
        }
    }

    /// The part of a row between `left` and `right`, which must be inside.
    fn row(&self, y: i32, left: i32, right: i32) -> &[Pixel] {
        &self.image[self.area.index(left, y)..][..(right - left) as usize]
    }
}

/// The frames of one window, in order.
pub(crate) struct Stream<P> {
    window: u64,
    frames: VecDeque<Shot<P>>,
    /// `pairs[i]` joins `frames[i]` and `frames[i + 1]`.
    pairs: VecDeque<Pair>,
    scratch: Scratch,
}

/// What changed between two neighbouring frames.
struct Pair {
    screen: Edge,
    /// Only when the window moved or changed size. Otherwise it is `screen`
    /// moved to the corner.
    corner: Option<Edge>,
}

impl<P: AsRef<[u8]>> Stream<P> {
    pub fn new(window: u64) -> Self {
        Self {
            window,
            frames: VecDeque::new(),
            pairs: VecDeque::new(),
            scratch: Scratch::default(),
        }
    }

    /// Whether the frame was compared with the one before it.
    pub fn push(&mut self, shot: Shot<P>, options: &Options, out: &mut Vec<Blip>) -> bool {
        if options.max_frames == 0 {
            return false;
        }
        if let Some(last) = self.frames.back() {
            // A window that jumped away shares nothing with its last frame.
            let (old, new) = (last.area(Lane::Screen), shot.area(Lane::Screen));
            if old.overlap(new).len() == 0 || old.union(new).len() > 2 * (old.len() + new.len()) {
                self.finish(options, out);
            }
        }
        let joined = self.frames.back().is_some();
        if let Some(last) = self.frames.back() {
            let edge = |lane, offset| Edge::new(last.view(lane), shot.view(lane), options, offset);
            let moved = last.position != shot.position || last.size != shot.size;
            self.pairs.push_back(Pair {
                screen: edge(Lane::Screen, [0, 0]),
                corner: moved.then(|| edge(Lane::Corner, shot.position)),
            });
        }
        self.frames.push_back(shot);
        // The frame before this one now has the frame after it.
        if self.frames.len() >= 3 {
            self.evaluate(self.frames.len() - 2, options, out);
        }
        // The next evaluation ends a frame later and looks back two frames
        // before the longest blip.
        while self.frames.len() > options.max_frames.saturating_add(3) {
            self.frames.pop_front();
            self.pairs.pop_front();
        }
        joined
    }

    /// End the sequence: a gap, a hidden window or the end of the recording.
    pub fn finish(&mut self, options: &Options, out: &mut Vec<Blip>) {
        if self.frames.len() >= 2 && options.max_frames > 0 {
            self.evaluate(self.frames.len() - 1, options, out);
        }
        self.frames.clear();
        self.pairs.clear();
    }

    /// Look for blips that end just before frame `end`.
    fn evaluate(&mut self, end: usize, options: &Options, out: &mut Vec<Blip>) {
        for length in 1..=options.max_frames.min(end.saturating_sub(1)) {
            let first = end - length;
            let start = &self.frames[first];
            if self.frames[end].time.saturating_sub(start.time) > options.max_time {
                break;
            }
            let moved = (first - 1..end).any(|pair| self.pairs[pair].corner.is_some());
            let mut hits = self.look(Lane::Screen, first, end, options);
            if moved {
                for mut hit in self.look(Lane::Corner, first, end, options) {
                    hit.bounds = hit.bounds.moved(self.frames[first].position);
                    merge_hit(&mut hits, hit, 0, |old, new| old.max(new));
                }
            }
            let start = &self.frames[first];
            for hit in hits {
                out.push(Blip {
                    window: self.window,
                    index: start.index,
                    time: start.time,
                    frames: length,
                    bounds: Rect::new(
                        hit.bounds.left,
                        hit.bounds.top,
                        hit.bounds.width() as u32,
                        hit.bounds.height() as u32,
                    ),
                    pixels: hit.pixels,
                });
            }
        }
    }

    /// Blips in frames `first..end`, with the bounds as the lane sees them.
    fn look(&mut self, lane: Lane, first: usize, end: usize, options: &Options) -> Vec<Hit> {
        let edge = |pair: usize| {
            let Pair { screen, corner } = &self.pairs[pair];
            match (lane, corner) {
                (Lane::Screen, _) => screen.at([0, 0]),
                (Lane::Corner, Some(corner)) => corner.at([0, 0]),
                (Lane::Corner, None) => screen.at(self.frames[pair].position),
            }
        };
        let (enter, exit) = (edge(first - 1), edge(end - 1));
        if enter.positions.is_empty() || exit.positions.is_empty() {
            return Vec::new();
        }
        let views: Vec<_> = (first - 1..=end)
            .map(|i| self.frames[i].view(lane))
            .collect();
        let canvas = views
            .iter()
            .fold(views[0].area, |canvas, view| canvas.union(view.area));
        let largest = views.iter().map(|view| view.area.len()).max().unwrap_or(0);
        if canvas.len() > MAX_SPREAD * largest {
            return Vec::new();
        }
        let moves = |before: usize| {
            let (old, new) = (&self.frames[before], &self.frames[before + 1]);
            known_moves(old.area(Lane::Screen), new.area(Lane::Screen), lane)
        };
        let span = Span {
            moved_in: moves(first - 1),
            moved_out: moves(end - 1),
            previous: first.checked_sub(2).map(|i| self.frames[i].view(lane)),
            before: views[0],
            inside: &views[1..views.len() - 1],
            after: views[views.len() - 1],
            next: self.frames.get(end + 1).map(|shot| shot.view(lane)),
            canvas,
            tolerance: options.tolerance,
        };
        self.scratch.visit(&span, enter, exit, options.min_pixels)
    }
}

/// The pixels that differ between two neighbouring frames.
struct Edge {
    area: Area,
    /// Where in `area`, row by row.
    positions: Vec<u32>,
}

impl Edge {
    /// `offset` is where the views' 0, 0 is on screen.
    fn new(before: View<'_>, after: View<'_>, options: &Options, offset: [i32; 2]) -> Self {
        let here = |rect: Rect| Area::of(rect).moved(offset.map(|by| -by));
        let area = before.area.union(after.area);
        let mut edge = Self {
            area,
            positions: Vec::new(),
        };
        let ignore: Vec<_> = options.ignore.iter().map(|&rect| here(rect)).collect();
        let both = before.area.overlap(after.area).overlap(area);
        let tolerance = options.tolerance;
        for y in area.top..area.bottom {
            let mut mark = |x: i32| {
                if !ignore.iter().any(|rect| rect.contains(x, y)) {
                    edge.positions.push(area.index(x, y) as u32);
                }
            };
            let shared = if y >= both.top && y < both.bottom && both.left < both.right {
                both.left..both.right
            } else {
                area.left..area.left
            };
            for x in (area.left..shared.start).chain(shared.end..area.right) {
                if differs(before.get(x, y), after.get(x, y), tolerance) {
                    mark(x);
                }
            }
            if shared.is_empty() {
                continue;
            }
            let old = before.row(y, shared.start, shared.end);
            let new = after.row(y, shared.start, shared.end);
            if old == new {
                continue;
            }
            for (x, (old, new)) in shared.zip(old.iter().zip(new)) {
                if differs(*old, *new, tolerance) {
                    mark(x);
                }
            }
        }
        edge
    }

    /// The same changes, seen from `origin`.
    fn at(&self, origin: [i32; 2]) -> EdgeRef<'_> {
        EdgeRef {
            area: self.area.moved(origin.map(|by| -by)),
            positions: &self.positions,
        }
    }
}

#[derive(Clone, Copy)]
struct EdgeRef<'a> {
    area: Area,
    positions: &'a [u32],
}

/// How far things that the lane does not hold still moved between two
/// frames. On screen, what is fixed to a corner of the window moves as that
/// corner does. Corner on corner, what stays put on screen and what is fixed
/// to another corner move against the top left one.
fn known_moves(old: Area, new: Area, lane: Lane) -> Vec<(i32, i32)> {
    let mut found = vec![(0, 0)];
    for x in [new.left - old.left, new.right - old.right] {
        for y in [new.top - old.top, new.bottom - old.bottom] {
            found.push((x, y));
        }
    }
    let held = match lane {
        Lane::Screen => (0, 0),
        Lane::Corner => found[1],
    };
    let mut moves = Vec::new();
    for (x, y) in found {
        let relative = (x - held.0, y - held.1);
        if relative != (0, 0) && !moves.contains(&relative) {
            moves.push(relative);
        }
    }
    moves
}

struct Span<'a> {
    /// `known_moves` into the first frame of the supposed blip, and out of
    /// its last.
    moved_in: Vec<(i32, i32)>,
    moved_out: Vec<(i32, i32)>,
    previous: Option<View<'a>>,
    before: View<'a>,
    /// The frames of the supposed blip.
    inside: &'a [View<'a>],
    after: View<'a>,
    next: Option<View<'a>>,
    /// Covers every frame from `before` to `after`.
    canvas: Area,
    tolerance: u8,
}

impl Span<'_> {
    /// Where the window covers the pixel only before or only after, one
    /// side is unknown: there is nothing to return to. Such pixels are no
    /// part of a blip and do not join others into one.
    fn known(&self, x: i32, y: i32) -> bool {
        self.before.area.contains(x, y) == self.after.area.contains(x, y)
    }

    fn returns(&self, x: i32, y: i32) -> bool {
        if !self.known(x, y) {
            return false;
        }
        let (before, after) = (self.before.get(x, y), self.after.get(x, y));
        self.inside
            .iter()
            .all(|frame| off_segment(before, frame.get(x, y), after, self.tolerance))
    }
}

struct Hit {
    bounds: Area,
    pixels: usize,
}

/// The pixel changed on the way into the supposed blip.
const ENTERED: u8 = 1;
/// The pixel changed on the way out.
const LEFT: u8 = 2;
const VISITED: u8 = 4;
/// `Span::returns` was worked out for the pixel, and what it said.
const TESTED: u8 = 8;
const RETURNS: u8 = 16;

#[derive(Default)]
struct Scratch {
    /// One for each pixel of the canvas.
    marks: Vec<u8>,
    stack: Vec<usize>,
    returned: Vec<(i32, i32)>,
}

impl Scratch {
    fn visit(
        &mut self,
        span: &Span<'_>,
        enter: EdgeRef<'_>,
        exit: EdgeRef<'_>,
        min_pixels: usize,
    ) -> Vec<Hit> {
        let canvas = span.canvas;
        let (width, height) = (canvas.width(), canvas.height());
        self.marks.clear();
        self.marks.resize(canvas.len(), 0);
        let all_known = span.before.area == span.after.area;
        for (edge, mark) in [(enter, ENTERED), (exit, LEFT)] {
            for &position in edge.positions {
                let (x, y) = edge.area.point(position as usize);
                if all_known || span.known(x, y) {
                    self.marks[canvas.index(x, y)] |= mark;
                }
            }
        }
        let seeds = if enter.positions.len() < exit.positions.len() {
            enter
        } else {
            exit
        };
        let mut hits = Vec::new();
        for &seed in seeds.positions {
            let (x, y) = seeds.area.point(seed as usize);
            let start = canvas.index(x, y);
            if self.marks[start] != ENTERED | LEFT {
                continue;
            }
            if !span.returns(x, y) {
                self.marks[start] |= TESTED;
                continue;
            }
            self.marks[start] |= VISITED | TESTED | RETURNS;
            self.stack.push(start);
            self.returned.clear();
            let (mut entering, mut leaving, mut area) = (0, 0, 0usize);
            let mut bounds = Area::new([x, y], [1, 1]);
            while let Some(at) = self.stack.pop() {
                let mark = self.marks[at];
                let (column, row) = (at % width, at / width);
                if mark & (ENTERED | LEFT) == ENTERED | LEFT {
                    let (x, y) = (canvas.left + column as i32, canvas.top + row as i32);
                    let returns = if mark & TESTED == 0 {
                        span.returns(x, y)
                    } else {
                        mark & RETURNS != 0
                    };
                    if returns {
                        self.returned.push((x, y));
                        bounds.include(x, y);
                    }
                }
                entering += usize::from(mark & ENTERED != 0);
                leaving += usize::from(mark & LEFT != 0);
                area += 1;
                for near_row in row.saturating_sub(1)..(row + 2).min(height) {
                    for near_column in column.saturating_sub(1)..(column + 2).min(width) {
                        let near = near_row * width + near_column;
                        let mark = self.marks[near];
                        if mark != 0 && mark & VISITED == 0 {
                            self.marks[near] = mark | VISITED;
                            self.stack.push(near);
                        }
                    }
                }
            }
            let pixels = self.returned.len();
            if pixels >= min_pixels
                && pixels >= area.div_ceil(2)
                && pixels >= entering.min(leaving) - entering.min(leaving) / 4
                && !looks_like_motion(span, &self.returned)
            {
                merge_hit(&mut hits, Hit { bounds, pixels }, 1, |old, new| old + new);
            }
        }
        hits
    }
}

/// Join `hit` with the hits it touches or comes within `gap` pixels of.
fn merge_hit(hits: &mut Vec<Hit>, mut hit: Hit, gap: i32, count: fn(usize, usize) -> usize) {
    let mut index = 0;
    while index < hits.len() {
        let (a, b) = (hit.bounds, hits[index].bounds);
        if a.left <= b.right + gap
            && b.left <= a.right + gap
            && a.top <= b.bottom + gap
            && b.top <= a.bottom + gap
        {
            let other = hits.swap_remove(index);
            hit.bounds = a.union(b);
            hit.pixels = count(hit.pixels, other.pixels);
            index = 0;
        } else {
            index += 1;
        }
    }
    hits.push(hit);
}

fn looks_like_motion(span: &Span<'_>, returned: &[(i32, i32)]) -> bool {
    let (before, after) = (span.before, span.after);
    let first = span.inside[0];
    let last = span.inside[span.inside.len() - 1];
    let stride = returned.len().div_ceil(MOTION_SAMPLES);
    let samples: Vec<_> = returned.iter().step_by(stride).copied().collect();
    // Something that grows while it moves does not fit one shift from end
    // to end, so a few samples may disagree.
    let misses = samples.len() / MOTION_MISSES;
    if rides_with_window(span, &samples, misses) {
        return true;
    }
    let entrance = Pattern {
        samples: &samples,
        colors: samples
            .iter()
            .map(|&(x, y)| (before.get(x, y), first.get(x, y)))
            .collect(),
        tolerance: span.tolerance,
        misses,
    };
    // An object crossing the patch leaves the opposite change on one side
    // when it enters and on the other side when it leaves.
    if any_offset(|dx, dy| {
        entrance.matches((first, before), dx, dy)
            && any_offset(|nx, ny| dx * nx + dy * ny < 0 && entrance.matches((last, after), nx, ny))
    }) {
        return true;
    }

    if fades_along(span, &samples, misses) {
        return true;
    }

    // A small reversal followed by a hold can be the end of an ease-out.
    // Look for a similar movement already in progress immediately beforehand.
    let (Some(previous), Some(next)) = (span.previous, span.next) else {
        return false;
    };
    if samples
        .iter()
        .any(|&(x, y)| differs(after.get(x, y), next.get(x, y), span.tolerance))
    {
        return false;
    }
    any_offset(|dx, dy| entrance.matches((previous, before), dx, dy))
}

/// The window moved or changed size, and what it shows went along.
///
/// A sample came with a move when it shows what was that far back in the
/// frame before, and what it showed before is now that far on. It went with
/// a move likewise. Where the pixel ends as it began, it must have come and
/// gone in the same direction: something passed. Where it ends different,
/// coming or going is enough: the picture moved and then changed for good,
/// or changed and then moved. This holds at any speed and for anything that
/// moves as `known_moves` says, thin or not.
fn rides_with_window(span: &Span<'_>, samples: &[(i32, i32)], misses: usize) -> bool {
    if span.moved_in.is_empty() && span.moved_out.is_empty() {
        return false;
    }
    let (before, after) = (span.before, span.after);
    let first = span.inside[0];
    let last = span.inside[span.inside.len() - 1];
    let same = |a: Pixel, b: Pixel| !differs(a, b, span.tolerance);
    let carried = |&(x, y): &(i32, i32)| {
        // What comes from beyond a frame's edge, or goes there, was not
        // recorded: it cannot speak against the move.
        let agrees = |a: View<'_>, ax: i32, ay: i32, b: View<'_>, bx: i32, by: i32| {
            !b.area.contains(bx, by) || same(a.get(ax, ay), b.get(bx, by))
        };
        let came = |&(mx, my): &(i32, i32)| {
            agrees(first, x, y, before, x - mx, y - my)
                && agrees(before, x, y, first, x + mx, y + my)
        };
        let went = |&(mx, my): &(i32, i32)| {
            agrees(last, x, y, after, x + mx, y + my) && agrees(after, x, y, last, x - mx, y - my)
        };
        if same(before.get(x, y), after.get(x, y)) {
            span.moved_in.iter().any(|by| {
                came(by)
                    && span
                        .moved_out
                        .iter()
                        .any(|on| by.0 * on.0 + by.1 * on.1 > 0 && went(on))
            })
        } else {
            span.moved_in.iter().any(came) || span.moved_out.iter().any(went)
        }
    };
    samples.iter().filter(|sample| !carried(sample)).count() <= misses
}

/// What shows is on its way in or out while its window changes: a row that
/// slides, grows and fades as its window turns into another.
///
/// Each sample is a fainter copy of what the frame before had at the place
/// the window's change points back to, or of what the frame after has
/// where it points on. A picture keeps its place on the window's middle, on
/// the middle of a side or on a corner, and grows by up to as much as the
/// window grows.
///
/// At its old size only a copy that is fainter counts: what
/// `rides_with_window` did not take at full strength is not taken here
/// either, so a picture out of place for a frame stays a blip, and so does
/// one that goes blank.
fn fades_along(span: &Span<'_>, samples: &[(i32, i32)], misses: usize) -> bool {
    let first = span.inside[0];
    let last = span.inside[span.inside.len() - 1];
    fades_from(
        first,
        (span.before, span.after),
        samples,
        misses,
        span.tolerance,
    ) || fades_from(
        last,
        (span.after, span.before),
        samples,
        misses,
        span.tolerance,
    )
}

/// How many sizes between the window's old and new one a picture is tried at.
const FADE_SIZES: usize = 4;
/// How far from the place worked out a copy may lie, in pixels.
const FADE_SLACK: i32 = 2;

/// `shown` at each sample is what `near` has where the sample came from,
/// partly faded into what `far`, the frame on the other side, has at the
/// sample itself.
fn fades_from(
    shown: View<'_>,
    (near, far): (View<'_>, View<'_>),
    samples: &[(i32, i32)],
    misses: usize,
    tolerance: u8,
) -> bool {
    // A picture drawn at another size has other values along its edges.
    let loose = tolerance.saturating_mul(4).max(8);
    let holds = |area: Area| {
        let (left, top) = (area.left as f32, area.top as f32);
        let (right, bottom) = (area.right as f32, area.bottom as f32);
        let across = [(left + right) / 2.0, left, right];
        let down = [(top + bottom) / 2.0, top, bottom];
        across.into_iter().flat_map(move |x| down.map(|y| (x, y)))
    };
    let grown = shown.area.width() as f32 / near.area.width().max(1) as f32;
    let sizes = if shown.area.width() == near.area.width() {
        0
    } else {
        FADE_SIZES
    };
    for size in 0..=sizes {
        let scale = 1.0 + (grown - 1.0) * size as f32 / FADE_SIZES as f32;
        for (held, was) in holds(shown.area).zip(holds(near.area)) {
            if size == 0 && held == was {
                // Nothing moved: there is no way to have come.
                continue;
            }
            let mut missed = 0;
            let fits = samples.iter().all(|&(x, y)| {
                let from_x = (was.0 + (x as f32 + 0.5 - held.0) / scale).floor() as i32;
                let from_y = (was.1 + (y as f32 + 0.5 - held.1) / scale).floor() as i32;
                let here = if far.area.contains(x, y) {
                    far.get(x, y)
                } else {
                    near.get(x, y)
                };
                let shown = shown.get(x, y);
                let fit = (-FADE_SLACK..=FADE_SLACK).any(|dy| {
                    (-FADE_SLACK..=FADE_SLACK).any(|dx| {
                        let (bx, by) = (from_x + dx, from_y + dy);
                        near.area.contains(bx, by) && {
                            let beside = near.get(bx, by);
                            differs(here, beside, tolerance)
                                && (size != 0 || differs(shown, beside, tolerance))
                                && !off_segment(here, shown, beside, loose)
                        }
                    })
                });
                missed += usize::from(!fit);
                missed <= misses
            });
            if fits {
                return true;
            }
        }
    }
    false
}

fn any_offset(mut matches: impl FnMut(i32, i32) -> bool) -> bool {
    for y in -MOTION_RADIUS..=MOTION_RADIUS {
        for x in -MOTION_RADIUS..=MOTION_RADIUS {
            if (x != 0 || y != 0) && matches(x, y) {
                return true;
            }
        }
    }
    false
}

struct Pattern<'a> {
    samples: &'a [(i32, i32)],
    /// What each sample showed before and in the first frame of the blip.
    colors: Vec<(Pixel, Pixel)>,
    tolerance: u8,
    misses: usize,
}

impl Pattern<'_> {
    /// The same change happened `dx, dy` away between the two observed frames.
    fn matches(&self, observed: (View<'_>, View<'_>), dx: i32, dy: i32) -> bool {
        let tolerance = self.tolerance;
        let mut missed = 0;
        for (&(x, y), &(before, after)) in self.samples.iter().zip(&self.colors) {
            let old = observed.0.get(x + dx, y + dy);
            let fits = !differs(before, old, tolerance) && {
                let new = observed.1.get(x + dx, y + dy);
                !differs(after, new, tolerance) && differs(old, new, tolerance)
            };
            if !fits {
                missed += 1;
                if missed > self.misses {
                    return false;
                }
            }
        }
        true
    }
}

// A pass or fade can produce a blend of its two endpoints. All channels
// must be compatible with the same blend, so an overlay may still stand
// out on a pixel whose endpoints changed with the scene.
fn off_segment(before: Pixel, sample: Pixel, after: Pixel, tolerance: u8) -> bool {
    if before == after {
        return differs(before, sample, tolerance);
    }
    // The share of the way from `before` to `after` that fits every channel
    // so far, as two fractions with positive denominators.
    let (mut lower, mut upper) = ((0, 1), (1, 1));
    let tolerance = i32::from(tolerance);
    for channel in 0..4 {
        let from = i32::from(before[channel]);
        let step = i32::from(after[channel]) - from;
        let offset = i32::from(sample[channel]) - from;
        if step == 0 {
            if offset.abs() > tolerance {
                return true;
            }
            continue;
        }
        let (offset, step) = (offset * step.signum(), step.abs());
        if (offset - tolerance) * lower.1 > lower.0 * step {
            lower = (offset - tolerance, step);
        }
        if (offset + tolerance) * upper.1 < upper.0 * step {
            upper = (offset + tolerance, step);
        }
        if lower.0 * upper.1 > upper.0 * lower.1 {
            return true;
        }
    }
    false
}

fn differs(a: Pixel, b: Pixel, tolerance: u8) -> bool {
    if tolerance == 0 {
        a != b
    } else {
        a[0].abs_diff(b[0]) > tolerance
            || a[1].abs_diff(b[1]) > tolerance
            || a[2].abs_diff(b[2]) > tolerance
            || a[3].abs_diff(b[3]) > tolerance
    }
}
