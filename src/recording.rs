//! A recording on disk.
//!
//! The file is a 12-byte header and then one record per frame, written whole
//! as soon as it is compressed, so a crash loses at most the frames still in
//! the queue. A closed recording ends with a record that holds the totals.
//! Numbers are little-endian.
//!
//! A frame record is 68 fixed bytes (kind, flags, encoding, label and data
//! lengths, time, placement, size, DPI, frames dropped before it, and
//! checksums of the data, the label and these bytes), the label and the data.
//! See `codec` for the data.

use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    thread::JoinHandle,
    time::Duration,
};

use crate::{Blip, Frame, Rect, Result, invalid, recorder::blips};

mod codec;

const MAGIC: [u8; 8] = *b"winrec\r\n";
const VERSION: u32 = 1;
const HEADER: usize = 12;
const FRAME: u8 = 1;
const END: u8 = 2;
const FIXED: usize = 68;
const END_LEN: usize = 24;

/// The whole frame, predicted from the row above.
const KEY: u8 = 0;
/// Changes from the window's previous frame in the file.
const DELTA: u8 = 1;
/// Equal to the window's previous frame in the file.
const SAME: u8 = 2;

/// Reading one frame decodes at most this many others first.
const MAX_CHAIN: u32 = 64;
/// 5120x2880 fits. A reader allocates four bytes for each.
const MAX_PIXELS: u64 = 1 << 24;
const MAX_POSITION: u32 = 1 << 24;
/// Uncompressed frames waiting for the worker: this much, or
/// `QUEUE_LEAST` frames if they are larger.
const QUEUE_BYTES: usize = 64 << 20;
const QUEUE_LEAST: usize = 8;
const QUEUE_FRAMES: usize = 64;
/// Windows whose last frame the worker or a reader keeps.
const KEPT_WINDOWS: usize = 4;
/// Windows a check follows at once. One that draws again after 16 others
/// have starts a new sequence.
const CHECKED_WINDOWS: usize = 16;

/// Where a frame's window sat on screen, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub window: u64,
    pub x: i32,
    pub y: i32,
    pub visible: bool,
}

#[derive(Clone, Debug)]
pub struct FrameInfo {
    pub index: usize,
    pub time: Duration,
    pub placement: Placement,
    pub size: [u32; 2],
    pub dpi: [f32; 2],
    pub label: Option<String>,
    /// Frames of this window that were dropped just before this one.
    pub dropped_before: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Summary {
    pub frames: usize,
    pub dropped: usize,
}

struct Job {
    time: u64,
    placement: Placement,
    label: Option<Box<str>>,
    frame: Frame,
    dropped_before: u32,
}

#[derive(Default)]
struct Shared {
    queued_bytes: AtomicUsize,
    dropped: AtomicUsize,
    /// The byte limit was reached or writing failed: nothing more is written.
    closed: AtomicBool,
    /// What the file holds, all of it whole records.
    bytes: AtomicU64,
    frames: AtomicUsize,
}

/// Writes frames to a file from a worker thread.
pub struct RecordingWriter {
    jobs: Option<SyncSender<Job>>,
    worker: Option<JoinHandle<std::io::Result<()>>>,
    /// To close the file if the worker is gone.
    file: File,
    shared: Arc<Shared>,
    /// Frames given to `push` or `skip`.
    offered: usize,
    next_index: usize,
    /// Dropped frames not yet noted on a later frame, by window.
    gaps: Vec<(u64, u32)>,
}

impl RecordingWriter {
    /// The file never grows beyond `limit_bytes`; frames that do not fit are dropped.
    pub fn create(path: impl AsRef<Path>, limit_bytes: u64) -> Result<Self> {
        let mut file = File::create(path)?;
        let mut header = MAGIC.to_vec();
        header.extend_from_slice(&VERSION.to_le_bytes());
        file.write_all(&header)?;
        let shared = Arc::new(Shared {
            bytes: AtomicU64::new(HEADER as u64),
            ..Default::default()
        });
        let ours = file.try_clone()?;
        let (jobs, queue) = sync_channel(QUEUE_FRAMES);
        let worker = Worker {
            file,
            limit: limit_bytes,
            previous: Vec::new(),
            shared: shared.clone(),
            record: Vec::new(),
            scratch: Vec::new(),
        };
        let worker = std::thread::Builder::new()
            .name("winstage recording".into())
            .spawn(move || worker.run(queue))?;
        Ok(Self {
            jobs: Some(jobs),
            worker: Some(worker),
            file: ours,
            shared,
            offered: 0,
            next_index: 0,
            gaps: Vec::new(),
        })
    }

    /// The frame's index, or `None` when it was dropped. Never waits for the disk.
    ///
    /// A frame is dropped when the worker is behind, when the file is full and
    /// after a write failed; `finish` reports the failure. Once the file is
    /// full, an index given for a frame still in the queue names no frame.
    pub fn push(
        &mut self,
        time: Duration,
        placement: Placement,
        label: Option<&str>,
        frame: Frame,
    ) -> Result<Option<usize>> {
        let [width, height] = frame.size();
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(invalid("frame is too large to record"));
        }
        if too_far(placement) {
            return Err(invalid("window position is too far out to record"));
        }
        if label.is_some_and(|label| label.len() > usize::from(u16::MAX)) {
            return Err(invalid("frame label is too long"));
        }
        let time =
            u64::try_from(time.as_nanos()).map_err(|_| invalid("frame time is too large"))?;
        self.offered += 1;
        let bytes = frame.bgra().len();
        let queued = self.shared.queued_bytes.load(Relaxed);
        let gap = self.gaps.iter().position(|gap| gap.0 == placement.window);
        let fits = queued + bytes <= QUEUE_BYTES.max(QUEUE_LEAST * bytes);
        if fits && !self.shared.closed.load(Relaxed) {
            self.shared.queued_bytes.fetch_add(bytes, Relaxed);
            let job = Job {
                time,
                placement,
                label: label.map(Into::into),
                frame,
                dropped_before: gap.map_or(0, |gap| self.gaps[gap].1),
            };
            let sent = match &self.jobs {
                Some(jobs) => jobs.try_send(job),
                None => Err(TrySendError::Disconnected(job)),
            };
            if sent.is_ok() {
                if let Some(gap) = gap {
                    self.gaps.swap_remove(gap);
                }
                self.next_index += 1;
                return Ok(Some(self.next_index - 1));
            }
            self.shared.queued_bytes.fetch_sub(bytes, Relaxed);
        }
        self.note_gap(placement.window);
        Ok(None)
    }

    /// Note a frame of this window that could not be captured, as a dropped one.
    pub fn skip(&mut self, window: u64) {
        self.offered += 1;
        self.note_gap(window);
    }

    fn note_gap(&mut self, window: u64) {
        self.shared.dropped.fetch_add(1, Relaxed);
        match self.gaps.iter_mut().find(|gap| gap.0 == window) {
            Some(gap) => gap.1 = gap.1.saturating_add(1),
            None => self.gaps.push((window, 1)),
        }
    }

    /// Wait until the worker has written what was pushed. For tools and tests
    /// that must not lose frames: an app has no reason to wait.
    pub fn drain(&self) {
        while self.shared.queued_bytes.load(Relaxed) > 0 {
            std::thread::sleep(Duration::from_micros(50));
        }
    }

    /// Wait for the queue to be written and close the file. Dropping the writer
    /// does the same, without saying what went wrong.
    pub fn finish(mut self) -> Result<Summary> {
        self.close()?;
        Ok(Summary {
            frames: self.shared.frames.load(Relaxed),
            dropped: self.shared.dropped.load(Relaxed),
        })
    }

    /// Does nothing the second time.
    fn close(&mut self) -> Result<()> {
        self.jobs = None;
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        wait_for_thread(&worker);
        if worker.is_finished() {
            let result = worker.join();
            return Ok(result.map_err(|_| invalid("the recording worker panicked"))??);
        }
        // The process is exiting, and Windows has ended the worker at whatever
        // it was doing. `join` would panic. What it had not written is lost.
        let frames = self.shared.frames.load(Relaxed);
        self.shared.dropped.store(self.offered - frames, Relaxed);
        let bytes = self.shared.bytes.load(Relaxed);
        self.file.set_len(bytes)?;
        self.file.seek(SeekFrom::Start(bytes))?;
        self.file.write_all(&end_record(&self.shared))?;
        Ok(())
    }
}

/// Until the thread has ended, whichever way.
#[cfg(windows)]
fn wait_for_thread<T>(thread: &JoinHandle<T>) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        System::Threading::{INFINITE, WaitForSingleObject},
    };
    unsafe { WaitForSingleObject(HANDLE(thread.as_raw_handle()), INFINITE) };
}

#[cfg(not(windows))]
fn wait_for_thread<T>(thread: &JoinHandle<T>) {
    while !thread.is_finished() {
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn end_record(shared: &Shared) -> Vec<u8> {
    let mut end = vec![END, 0, 0, 0];
    for count in [&shared.frames, &shared.dropped] {
        end.extend_from_slice(&(count.load(Relaxed) as u64).to_le_bytes());
    }
    end.extend_from_slice(&codec::checksum(&[&end]).to_le_bytes());
    end
}

impl Drop for RecordingWriter {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

struct Previous {
    window: u64,
    frame: Frame,
    chain: u32,
}

struct Worker {
    file: File,
    limit: u64,
    previous: Vec<Previous>,
    shared: Arc<Shared>,
    record: Vec<u8>,
    scratch: Vec<u8>,
}

impl Worker {
    fn run(mut self, queue: Receiver<Job>) -> std::io::Result<()> {
        let mut result = Ok(());
        for job in queue {
            let bytes = job.frame.bgra().len();
            if self.shared.closed.load(Relaxed) {
                self.shared.dropped.fetch_add(1, Relaxed);
            } else {
                result = self.write(job);
                if result.is_err() {
                    self.shared.closed.store(true, Relaxed);
                }
            }
            self.shared.queued_bytes.fetch_sub(bytes, Relaxed);
        }
        result?;
        self.file.write_all(&end_record(&self.shared))
    }

    fn write(&mut self, job: Job) -> std::io::Result<()> {
        let [width, height] = job.frame.size();
        let pixels = job.frame.bgra();
        let known = self
            .previous
            .iter()
            .position(|previous| previous.window == job.placement.window);
        let base = known.map(|known| &self.previous[known]).filter(|previous| {
            previous.frame.size() == job.frame.size() && previous.chain < MAX_CHAIN
        });
        let encoding = match base {
            Some(base) if base.frame.bgra() == pixels => SAME,
            Some(_) => DELTA,
            None => KEY,
        };
        let label = job.label.as_deref().unwrap_or_default().as_bytes();
        let record = &mut self.record;
        record.clear();
        record.extend_from_slice(&[FRAME, u8::from(job.placement.visible), encoding, 0]);
        record.extend_from_slice(&(label.len() as u16).to_le_bytes());
        record.extend_from_slice(&[0; 6]);
        record.extend_from_slice(&job.time.to_le_bytes());
        record.extend_from_slice(&job.placement.window.to_le_bytes());
        record.extend_from_slice(&job.placement.x.to_le_bytes());
        record.extend_from_slice(&job.placement.y.to_le_bytes());
        record.extend_from_slice(&width.to_le_bytes());
        record.extend_from_slice(&height.to_le_bytes());
        for dpi in job.frame.dpi() {
            record.extend_from_slice(&dpi.to_le_bytes());
        }
        record.extend_from_slice(&job.dropped_before.to_le_bytes());
        record.extend_from_slice(&[0; 4]);
        record.extend_from_slice(&codec::checksum(&[label]).to_le_bytes());
        record.extend_from_slice(&[0; 4]);
        record.extend_from_slice(label);
        let data = record.len();
        if encoding != SAME {
            let previous = base.map(|base| base.frame.bgra());
            codec::encode(pixels, previous, width as usize, &mut self.scratch, record);
        }
        let data_sum = codec::checksum(&[&record[data..]]);
        let len = (record.len() - data) as u32;
        record[8..12].copy_from_slice(&len.to_le_bytes());
        record[56..60].copy_from_slice(&data_sum.to_le_bytes());
        let head_sum = codec::checksum(&[&record[..FIXED - 4]]);
        record[FIXED - 4..FIXED].copy_from_slice(&head_sum.to_le_bytes());

        let written = self.shared.bytes.load(Relaxed);
        if written + record.len() as u64 + END_LEN as u64 > self.limit {
            self.shared.closed.store(true, Relaxed);
            self.shared.dropped.fetch_add(1, Relaxed);
            return Ok(());
        }
        // One write for each record: a crash cannot leave half of one behind
        // unless the system cut the write itself short.
        self.file.write_all(record)?;
        let written = written + record.len() as u64;
        self.shared.bytes.store(written, Relaxed);
        self.shared.frames.fetch_add(1, Relaxed);
        let chain = if encoding == KEY {
            0
        } else {
            base.map_or(0, |base| base.chain + 1)
        };
        if let Some(known) = known {
            self.previous.remove(known);
        } else if self.previous.len() == KEPT_WINDOWS {
            self.previous.remove(0);
        }
        self.previous.push(Previous {
            window: job.placement.window,
            frame: job.frame,
            chain,
        });
        Ok(())
    }
}

struct Entry {
    offset: u64,
    len: u32,
    sum: u32,
    encoding: u8,
    /// The frame a `DELTA` or `SAME` frame builds on.
    base: usize,
}

struct Decoded {
    index: usize,
    pixels: Vec<u8>,
}

trait Source: Read + Seek + Send {}

impl<T: Read + Seek + Send> Source for T {}

/// Reads a recording. Opening reads the frame headers only.
pub struct RecordingReader {
    file: Box<dyn Source>,
    info: Vec<FrameInfo>,
    entries: Vec<Entry>,
    complete: bool,
    dropped: usize,
    decoded: Vec<Decoded>,
    data: Vec<u8>,
}

impl RecordingReader {
    /// A recording cut short opens up to its last whole frame. A file that is
    /// damaged anywhere else, or is not a recording, is an error.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_reader(File::open(path)?)
    }

    /// As `open`, for a recording that is not a file.
    pub fn from_reader(source: impl Read + Seek + Send + 'static) -> Result<Self> {
        let mut file: Box<dyn Source> = Box::new(source);
        let size = file.seek(SeekFrom::End(0))?;
        file.rewind()?;
        let mut input = BufReader::new(&mut file);
        let mut header = [0; HEADER];
        if size < HEADER as u64 || input.read_exact(&mut header).is_err() || header[..8] != MAGIC {
            return Err(invalid("not a winstage recording"));
        }
        if header[8..] != VERSION.to_le_bytes() {
            return Err(invalid("the recording has an unknown version"));
        }
        let mut info: Vec<FrameInfo> = Vec::new();
        let mut entries: Vec<Entry> = Vec::new();
        let mut chains: Vec<u32> = Vec::new();
        let mut latest = HashMap::new();
        let (mut complete, mut dropped) = (false, 0usize);
        let mut at = HEADER as u64;
        let mut label = Vec::new();
        while at < size {
            let left = size - at;
            let mut fixed = [0; FIXED];
            input.read_exact(&mut fixed[..1])?;
            if fixed[0] == END {
                if left < END_LEN as u64 {
                    break;
                }
                input.read_exact(&mut fixed[1..END_LEN])?;
                let frames = u64::from_le_bytes(fixed[4..12].try_into().unwrap());
                if codec::checksum(&[&fixed[..20]]).to_le_bytes() != fixed[20..END_LEN]
                    || frames != info.len() as u64
                    || left != END_LEN as u64
                {
                    return Err(damaged());
                }
                dropped = usize::try_from(u64::from_le_bytes(fixed[12..20].try_into().unwrap()))
                    .map_err(|_| damaged())?;
                complete = true;
                break;
            }
            if fixed[0] != FRAME {
                return Err(damaged());
            }
            if left < FIXED as u64 {
                break;
            }
            input.read_exact(&mut fixed[1..])?;
            if codec::checksum(&[&fixed[..FIXED - 4]]).to_le_bytes() != fixed[FIXED - 4..] {
                return Err(damaged());
            }
            let label_len = u16::from_le_bytes([fixed[4], fixed[5]]) as usize;
            let head = (FIXED + label_len) as u64;
            if left < head {
                break;
            }
            label.resize(label_len, 0);
            input.read_exact(&mut label)?;
            let label_bytes = &label[..];
            let u32_at = |at: usize| u32::from_le_bytes(fixed[at..at + 4].try_into().unwrap());
            let u64_at = |at: usize| u64::from_le_bytes(fixed[at..at + 8].try_into().unwrap());
            let (flags, encoding, len) = (fixed[1], fixed[2], u32_at(8));
            let placement = Placement {
                window: u64_at(20),
                x: u32_at(28) as i32,
                y: u32_at(32) as i32,
                visible: flags & 1 == 1,
            };
            let size_px = [u32_at(36), u32_at(40)];
            let dpi = [f32::from_bits(u32_at(44)), f32::from_bits(u32_at(48))];
            let index = info.len();
            let base = latest.insert(placement.window, index);
            let chain = match (encoding, base) {
                (KEY, _) => 0,
                (DELTA | SAME, Some(base)) if info[base].size == size_px => chains[base] + 1,
                _ => return Err(damaged()),
            };
            if flags > 1
                || fixed[3] != 0
                || fixed[6..8] != [0; 2]
                || chain > MAX_CHAIN
                || (encoding == SAME && len != 0)
                || size_px.contains(&0)
                || u64::from(size_px[0]) * u64::from(size_px[1]) > MAX_PIXELS
                || too_far(placement)
                || codec::checksum(&[label_bytes]) != u32_at(60)
                || !dpi.into_iter().all(|dpi| dpi.is_finite() && dpi > 0.0)
            {
                return Err(damaged());
            }
            let text = if label_bytes.is_empty() {
                None
            } else {
                Some(String::from_utf8(label_bytes.to_vec()).map_err(|_| damaged())?)
            };
            if left < head + u64::from(len) {
                break;
            }
            input.seek_relative(i64::from(len))?;
            dropped = dropped.saturating_add(u32_at(52) as usize);
            info.push(FrameInfo {
                index,
                time: Duration::from_nanos(u64_at(12)),
                placement,
                size: size_px,
                dpi,
                label: text,
                dropped_before: u32_at(52) as usize,
            });
            entries.push(Entry {
                offset: at + head,
                len,
                sum: u32_at(56),
                encoding,
                base: base.unwrap_or(0),
            });
            chains.push(chain);
            at += head + u64::from(len);
        }
        Ok(Self {
            file,
            info,
            entries,
            complete,
            dropped,
            decoded: Vec::new(),
            data: Vec::new(),
        })
    }

    pub fn info(&self) -> &[FrameInfo] {
        &self.info
    }

    /// False when the app did not close the recording, as after a crash.
    pub fn complete(&self) -> bool {
        self.complete
    }

    /// Frames the writer dropped. A recording that is not complete may have lost more.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Reading frames in order is cheap. Going back decodes up to 64 earlier frames.
    pub fn frame(&mut self, index: usize) -> Result<Frame> {
        let info = self.info.get(index).ok_or_else(no_frame)?;
        let ([width, height], dpi) = (info.size, info.dpi);
        Frame::from_bgra(width, height, dpi, self.pixels(index)?.to_vec())
    }

    pub(crate) fn pixels(&mut self, index: usize) -> Result<&[u8]> {
        let info = self.info.get(index).ok_or_else(no_frame)?;
        let bytes = info.size[0] as usize * info.size[1] as usize * 4;
        let mut todo = Vec::new();
        let mut at = index;
        let mut pixels = loop {
            if let Some(found) = self.decoded.iter().position(|decoded| decoded.index == at) {
                break self.decoded.remove(found).pixels;
            }
            todo.push(at);
            if self.entries[at].encoding == KEY {
                let mut pixels = Vec::new();
                pixels.try_reserve_exact(bytes).map_err(|_| no_memory())?;
                pixels.resize(bytes, 0);
                break pixels;
            }
            at = self.entries[at].base;
        };
        for &at in todo.iter().rev() {
            let entry = &self.entries[at];
            if entry.encoding == SAME {
                continue;
            }
            let len = entry.len as usize;
            self.data.clear();
            self.data.try_reserve(len).map_err(|_| no_memory())?;
            self.data.resize(len, 0);
            self.file.seek(SeekFrom::Start(entry.offset))?;
            self.file.read_exact(&mut self.data)?;
            if codec::checksum(&[&self.data]) != entry.sum {
                return Err(damaged());
            }
            codec::apply(&self.data, &mut pixels)?;
            if entry.encoding == KEY {
                codec::finish_rows(&mut pixels, self.info[at].size[0] as usize);
            }
        }
        if self.decoded.len() == KEPT_WINDOWS {
            self.decoded.remove(0);
        }
        self.decoded.push(Decoded { index, pixels });
        Ok(&self.decoded.last().unwrap().pixels)
    }
}

fn too_far(placement: Placement) -> bool {
    placement.x.unsigned_abs() > MAX_POSITION || placement.y.unsigned_abs() > MAX_POSITION
}

fn damaged() -> Box<dyn std::error::Error + Send + Sync> {
    invalid("the recording is damaged")
}

fn no_frame() -> Box<dyn std::error::Error + Send + Sync> {
    invalid("the recording has no frame with that index")
}

fn no_memory() -> Box<dyn std::error::Error + Send + Sync> {
    invalid("not enough memory to read the frame")
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CheckOptions {
    /// The most frames a blip may show in. Set the ones you need after
    /// [`Default::default`].
    pub max_frames: usize,
    /// The longest a blip may last, from its first frame to the first frame
    /// after it. A blip needs both: few frames and a short time.
    ///
    /// The default is 50 ms: three frames at 60 Hz, so the two frames of
    /// `max_frames` fit with room for uneven timing. What stays longer than
    /// that is a state someone can see, such as a control that was hovered
    /// for a moment in an app that draws only on change. An app that draws
    /// slower than 40 frames a second needs a longer time to have two-frame
    /// blips found, and slower than 20 to have any found.
    pub max_time: Duration,
    pub min_pixels: u32,
    pub tolerance: u8,
    /// Left, top, width, height on screen.
    pub ignore: Vec<[i32; 4]>,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            max_frames: 2,
            max_time: Duration::from_millis(50),
            min_pixels: 400,
            tolerance: 2,
            ignore: Vec::new(),
        }
    }
}

/// What a check found, and how much it had to go by. No blips means little
/// when `judged` is 0 or far below the number of frames.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Report {
    pub blips: Vec<Blip>,
    /// Neighbouring frames of a window that were compared.
    pub pairs: usize,
    /// Frames with a neighbour on each side that were gone in time to be a blip.
    pub judged: usize,
    /// Frames with a neighbour on each side that stayed longer than `max_time`,
    /// so they are no blips, whatever they show.
    pub slow: usize,
    /// Places where dropped frames ended a sequence.
    pub gaps: usize,
    /// Places where a window jumped too far to be compared with where it was.
    pub jumps: usize,
}

/// One window's sequence.
struct Sequence {
    window: u64,
    stream: blips::Stream<Vec<u8>>,
    /// The time of its last frame, and whether there is one before it.
    last: Option<(Duration, bool)>,
}

/// Find blips in each window's frames, in the order they were drawn.
///
/// A frame of a hidden window and a gap where frames were dropped end a
/// sequence: nothing is compared across them. Memory holds `max_frames + 4`
/// frames for each window, however long the recording is.
pub fn check(recording: &mut RecordingReader, options: &CheckOptions) -> Result<Report> {
    let ignore = options.ignore.iter().map(|&[x, y, width, height]| {
        let size = (u32::try_from(width), u32::try_from(height));
        let (Ok(width), Ok(height)) = size else {
            return Err(invalid(
                "an ignored area needs a width and height of 0 or more",
            ));
        };
        Ok(Rect::new(x, y, width, height))
    });
    let mut report = Report::default();
    let options = blips::Options {
        max_frames: options.max_frames,
        max_time: options.max_time,
        min_pixels: options.min_pixels as usize,
        tolerance: options.tolerance,
        ignore: ignore.collect::<Result<_>>()?,
    };
    // The window used last is at the end.
    let mut sequences: Vec<Sequence> = Vec::new();
    for index in 0..recording.info.len() {
        let info = &recording.info[index];
        let (time, placement, size) = (info.time, info.placement, info.size);
        let gap = info.dropped_before > 0;
        let known = sequences
            .iter()
            .position(|sequence| sequence.window == placement.window);
        let mut sequence = match known {
            Some(known) => sequences.remove(known),
            None => Sequence {
                window: placement.window,
                stream: blips::Stream::new(placement.window),
                last: None,
            },
        };
        report.gaps += usize::from(gap);
        if gap || !placement.visible {
            sequence.stream.finish(&options, &mut report.blips);
            sequence.last = None;
        }
        if placement.visible {
            let shot = blips::Shot {
                index,
                time,
                position: [placement.x, placement.y],
                size,
                pixels: recording.pixels(index)?.to_vec(),
            };
            let joined = sequence.stream.push(shot, &options, &mut report.blips);
            if !joined && options.max_frames > 0 && sequence.last.take().is_some() {
                report.jumps += 1;
            }
            if let Some((last, inside)) = sequence.last {
                report.pairs += 1;
                if inside && time.saturating_sub(last) <= options.max_time {
                    report.judged += 1;
                } else if inside {
                    report.slow += 1;
                }
            }
            sequence.last = Some((time, sequence.last.is_some()));
        }
        if sequences.len() == CHECKED_WINDOWS {
            let mut oldest = sequences.remove(0);
            oldest.stream.finish(&options, &mut report.blips);
        }
        sequences.push(sequence);
    }
    for mut sequence in sequences {
        sequence.stream.finish(&options, &mut report.blips);
    }
    let place = |blip: &Blip| (blip.index, blip.frames, blip.bounds.y, blip.bounds.x);
    report.blips.sort_by_key(place);
    Ok(report)
}
