//! F8 incremental, F9 full and F11 sustained mixed diagnostics. Each
//! matching completion releases one more motion through Desk::seat_input.
use super::*;
use sumi_proto::screen::{Input, Rect, ScreenInput};
use sumi_rt::{clock_get, vmo_create_charged, vmo_read, vmo_write};
use windowd::workload::{self, Command, Pending, SAMPLES, SOURCE, Update};

const WARM: usize = 4;
const N: usize = 60;
const CASES: [(u32, u32); 3] = [(0, 0), (480, 300), (800, 600)];

struct Surface(Handle);
impl Drop for Surface {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}

#[derive(Default)]
pub(super) struct Stream {
    epoch: u64,
    right_first: bool,
    stress: bool,
    case: usize,
    count: usize,
    surface: Option<Surface>,
    start: u64,
    received: u64,
    read: u64,
    submitted: u64,
    copied: u64,
    source_bytes: u64,
    reads: u64,
    pending: Pending,
    frames: usize,
    oldest: u64,
    samples: Vec<[u64; 6]>,
}

impl Stream {
    pub fn start(&mut self, epoch: u64, right_first: bool, stress: bool) {
        self.right_first = right_first;
        self.epoch = epoch;
        self.stress = stress;
        self.samples.reserve_exact(if stress { SAMPLES } else { N });
    }
    pub fn active(&self) -> bool {
        self.epoch != 0
    }
    pub fn cancel(&mut self, desk: &mut Desk) {
        desk.force_full = false;
        desk.set_fixture(None);
        desk.fixture = Vec::new();
        *self = Self::default();
    }
    pub fn next(&mut self, log: Handle, desk: &mut Desk, l: &AttachedDesktop) -> Result<(), Error> {
        if !self.active() || self.received != 0 || desk.next_slot().is_none() {
            return Ok(());
        }
        let update = if self.stress {
            let u = workload::update(self.count.saturating_sub(WARM));
            desk.force_full = u.full;
            u
        } else {
            Update {
                size: CASES[self.case],
                ..Default::default()
            }
        };
        let (w, h) = update.size;
        let (max_w, max_h) = if self.stress { SOURCE } else { update.size };
        if self.count == 0 && max_w != 0 {
            let len = u64::from(max_w * max_h) * 4;
            let quota = quota_create(len.div_ceil(4096))?;
            let result = vmo_create_charged(quota, len);
            handle_close(quota)?;
            let vmo = Surface(result?);
            let mut row = vec![0xd8; max_w as usize * 4];
            for y in 0..max_h {
                if self.stress {
                    workload::text_row(y as usize, &mut row);
                } else {
                    row[0] = y as u8;
                }
                vmo_write(vmo.0, u64::from(y * max_w) * 4, &row)?;
            }
            desk.fixture.resize((max_w * max_h) as usize, 0);
            self.surface = Some(vmo);
        }
        let dx = if self.count.is_multiple_of(2) == self.right_first {
            8
        } else {
            -8
        };
        let mut batch = SeatInput {
            epoch: self.epoch,
            input: Input {
                events: vec![ScreenInput {
                    time_ns: 0,
                    kind: sumi_proto::input::REL,
                    code: 0,
                    value: dx,
                    mods: 0,
                }],
            },
        };
        if self.count == WARM {
            if self.stress {
                let _ = debug_write(log, "stress mixed begin");
            } else {
                let _ = debug_format(log, format_args!("bench {w}x{h} begin"));
            }
        }
        self.received = clock_get();
        batch.input.events[0].time_ns = self.received;
        if self.count == WARM {
            self.start = self.received;
        }
        desk.seat_input(l, &batch);
        self.read = 0;
        if w != 0 {
            let vmo = self.surface.as_ref().ok_or(Error::Invalid)?;
            let data = &mut desk.fixture[..(w * h) as usize];
            // SAFETY: exclusive initialized u32 storage, all bit patterns valid.
            let bytes = unsafe {
                std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u8>(), data.len() * 4)
            };
            let before = clock_get();
            vmo_read(vmo.0, update.offset, bytes)?;
            self.read = clock_get() - before;
            if self.count >= WARM {
                self.reads += 1;
                self.source_bytes += bytes.len() as u64;
            }
            if update.video {
                let tint = (self.count as u32 & 255) * 0x010101;
                for pixel in data {
                    *pixel ^= tint;
                }
            }
            if self.stress {
                desk.fixture_changed();
            }
            desk.set_fixture(Some(Rect {
                x: if dx > 0 { 104 } else { 96 },
                y: 80,
                w,
                h,
            }));
        } else {
            desk.set_fixture(None);
            if desk.force_full {
                // F9 explicitly measures a full refresh even when the
                // cursor is on a separate plane. F8 remains motion only.
                desk.fixture_changed();
            }
        }
        Ok(())
    }
    pub fn pointer_sent(&mut self, serial: u64, sent: u64) {
        if self.received != 0 {
            self.pending.sent(Command::Pointer(serial));
            // A paired packet keeps the same pre-encode frame timestamp
            // as an ordinary image submission.
            if self.submitted == 0 {
                self.submitted = sent;
            }
        }
    }
    pub fn submit(&mut self, frame: &SeatDamage) {
        if self.received != 0 {
            if self.count >= WARM {
                self.frames += 1;
                self.copied += frame
                    .damage
                    .rects
                    .iter()
                    .map(|r| u64::from(r.w * r.h) * 4)
                    .sum::<u64>();
            }
            self.pending.sent(Command::Frame(frame.submission));
            self.submitted = clock_get();
        }
    }
    /// True when a sustained sample has finished. The caller waits for
    /// release of the final image and the clean desktop before reporting.
    pub fn complete(
        &mut self,
        log: Handle,
        command: Command,
        ready: u64,
        backend: Option<u64>,
        desk: &mut Desk,
    ) -> bool {
        let Some((end, backend)) = self.pending.done(command, ready, backend) else {
            return false;
        };
        // Keep the original four metrics comparable. Report an actual
        // backend observation only when negotiated. Neither is vblank.
        let completion = backend.unwrap_or(end);
        if self.count >= WARM {
            self.oldest = self.oldest.max(completion.saturating_sub(self.submitted));
            self.samples.push([
                self.read,
                self.submitted - self.received - self.read,
                end.saturating_sub(self.submitted),
                end.saturating_sub(self.received),
                completion.saturating_sub(end),
                completion.saturating_sub(self.received),
            ]);
        }
        self.received = 0;
        self.submitted = 0;
        self.count += 1;
        let n = if self.stress { SAMPLES } else { N };
        if self.count == WARM + n {
            let (w, h) = CASES[self.case];
            // A concurrent repaint must not be reported as a clean
            // pointer-only run or inflate the requested frame count.
            if self.frames > n
                || (!self.stress
                    && self.frames != n
                    && !(self.frames == 0 && w == 0 && !desk.force_full))
            {
                let _ = debug_write(log, "benchmark interrupted by unexpected frames");
                self.cancel(desk);
                return false;
            }
            let rate =
                |time: u64| n as u64 * 1_000_000_000 / time.saturating_sub(self.start).max(1);
            let fps = rate(end);
            let label = if self.stress { "stress" } else { "bench" };
            if self.stress {
                // Includes IPC, queueing and execution. This is the oldest
                // measured outstanding job, not just device service time.
                let _ = debug_format(
                    log,
                    format_args!("oldest submission_to_backend_ns={}", self.oldest),
                );
                let over = self.samples.iter().filter(|s| s[5] > 16_666_667).count();
                let speed = rate(completion);
                if self.frames == n {
                    let _ = debug_format(
                        log,
                        format_args!(
                            "stress mixed frames={n} fps={speed} seat_bytes={} source_bytes={} reads={} over_16ms667={over}",
                            self.copied, self.source_bytes, self.reads
                        ),
                    );
                } else {
                    let _ = debug_format(
                        log,
                        format_args!(
                            "stress mixed updates={n} ups={speed} frames={} pointers={} seat_bytes={} source_bytes={} reads={} over_16ms667={over}",
                            self.frames,
                            n - self.frames,
                            self.copied,
                            self.source_bytes,
                            self.reads
                        ),
                    );
                }
            } else if self.frames == 0 {
                let _ = debug_format(
                    log,
                    format_args!(
                        "bench {w}x{h} pointers={n} pps={} seat_bytes=0 source_bytes=0",
                        rate(completion)
                    ),
                );
            } else {
                let _ = debug_format(
                    log,
                    format_args!(
                        "bench {w}x{h} frames={N} fps={fps} seat_bytes={} source_bytes={}",
                        self.copied / N as u64,
                        w * h * 4
                    ),
                );
            }
            let keys = [
                "read",
                if self.frames == 0 { "route" } else { "compose" },
                "submit",
                "input",
                "backend",
                "input_to_backend",
            ];
            let count = if backend.is_some() { keys.len() } else { 4 };
            for (i, key) in keys[..count].iter().enumerate() {
                if i == 0 && self.frames == 0 {
                    continue;
                }
                self.samples.sort_unstable_by_key(|s| s[i]);
                let _ = debug_format(
                    log,
                    format_args!(
                        "{label} {key} us p50={} p95={} p99={} max={}",
                        (self.samples[n / 2 - 1][i] + self.samples[n / 2][i]) / 2000,
                        self.samples[(n * 95).div_ceil(100) - 1][i] / 1000,
                        self.samples[(n * 99).div_ceil(100) - 1][i] / 1000,
                        self.samples[n - 1][i] / 1000
                    ),
                );
            }
            if self.stress {
                self.cancel(desk);
                return true;
            }
            self.case += 1;
            self.surface = None;
            self.samples.clear();
            self.copied = 0;
            self.frames = 0;
            self.count = 0;
            if self.case == CASES.len() {
                self.cancel(desk);
                let _ = debug_write(log, "bench complete");
            }
        }
        false
    }
}

/// Frames that Ctrl+F11 makes after warming up, and how many it ignores first.
const PIPE_WARM: usize = 8;
const PIPE_N: usize = 600;
/// The tile Ctrl+F11 changes on every frame.
const PIPE_TILE: Rect = Rect {
    x: 100,
    y: 80,
    w: 480,
    h: 300,
};

/// Ctrl+F11, sustained pipelined frames: the tile's pixels change on every
/// frame, as video or a game would change them, and the next change is made
/// as soon as a slot is free rather than when the last frame completes. So
/// up to two images can be with the display at once, and the slots alternate.
/// No pointer motion: only images.
#[derive(Default)]
pub(super) struct Pipeline {
    active: bool,
    /// Under the desktop's frame pace (Ctrl+Shift+F11), not unpaced.
    paced: bool,
    /// When the change not yet submitted was made; zero when there is none.
    made: u64,
    /// Frames submitted and completed.
    submitted: usize,
    completed: usize,
    /// Submitted frames not yet completed: submission and when it was made.
    pending: std::collections::VecDeque<(u64, u64)>,
    high: usize,
    start: u64,
    samples: Vec<u64>,
    tint: u32,
}

impl Pipeline {
    /// `paced`: run under the desktop's frame pace instead of measuring
    /// capacity.
    pub fn start(&mut self, desk: &mut Desk, paced: bool) {
        let len = (PIPE_TILE.w * PIPE_TILE.h) as usize;
        desk.fixture = (0..len)
            .map(|i| {
                let (x, y) = (
                    (i % PIPE_TILE.w as usize) as u32,
                    (i / PIPE_TILE.w as usize) as u32,
                );
                0x0020_4060 ^ ((x & 0xff) << 16) ^ ((y & 0xff) << 8) ^ ((x ^ y) & 0xff)
            })
            .collect();
        desk.set_fixture(Some(PIPE_TILE));
        *self = Self {
            active: true,
            paced,
            samples: Vec::with_capacity(PIPE_N),
            ..Self::default()
        };
    }
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn paced(&self) -> bool {
        self.paced
    }
    pub fn cancel(&mut self, desk: &mut Desk) {
        if self.active {
            desk.set_fixture(None);
            desk.fixture = Vec::new();
        }
        *self = Self::default();
    }
    fn total() -> usize {
        PIPE_WARM + PIPE_N
    }
    /// True while another change is owed and a slot is free for it: the
    /// caller then polls instead of waiting for the device.
    pub fn wants_slot(&self, desk: &Desk) -> bool {
        self.active
            && self.made == 0
            && self.submitted < Self::total()
            && desk.next_slot().is_some()
    }
    /// Makes the next change if a slot is free for it.
    pub fn next(&mut self, desk: &mut Desk) {
        if !self.wants_slot(desk) {
            return;
        }
        self.tint = self.tint.wrapping_add(0x0003_0507);
        let tint = self.tint;
        for pixel in &mut desk.fixture {
            *pixel ^= tint;
        }
        desk.fixture_changed();
        self.made = clock_get();
    }
    pub fn submit(&mut self, frame: &SeatDamage) {
        if !self.active || self.made == 0 {
            return;
        }
        self.pending
            .push_back((frame.submission, std::mem::take(&mut self.made)));
        self.submitted += 1;
        self.high = self.high.max(self.pending.len());
    }
    /// A completed frame; `time` is the backend's completion where known.
    /// True when the run is over and the report written. Only current
    /// completions arrive here: a stale one comes with a new epoch, and
    /// the epoch change cancels the run.
    pub fn complete(&mut self, log: Handle, submission: u64, time: u64, desk: &mut Desk) -> bool {
        let Some(at) = self.pending.iter().position(|&(s, _)| s == submission) else {
            return false;
        };
        // Completions come in order; one that overtook another ends both.
        for (_, made) in self.pending.drain(..=at) {
            self.completed += 1;
            if self.completed == PIPE_WARM {
                self.start = time;
            } else if self.completed > PIPE_WARM {
                self.samples.push(time.saturating_sub(made));
            }
        }
        if self.completed < Self::total() {
            return false;
        }
        let n = self.samples.len();
        let fps = n as u64 * 1_000_000_000 / time.saturating_sub(self.start).max(1);
        self.samples.sort_unstable();
        let _ = debug_format(
            log,
            format_args!(
                "pipeline {}frames={n} fps={fps} high={} made_to_backend us p50={} p95={} p99={} max={}",
                if self.paced { "paced " } else { "" },
                self.high,
                self.samples[n / 2] / 1000,
                self.samples[(n * 95).div_ceil(100) - 1] / 1000,
                self.samples[(n * 99).div_ceil(100) - 1] / 1000,
                self.samples[n - 1] / 1000
            ),
        );
        // The test checks the pace itself, with room for a late tick:
        // unpaced, the same changes run at hundreds of frames a second.
        if self.paced {
            let _ = debug_write(
                log,
                if fps <= 65 {
                    "pipeline pace kept"
                } else {
                    "pipeline pace lost"
                },
            );
        }
        let _ = debug_write(log, "pipeline complete");
        self.cancel(desk);
        true
    }
}
