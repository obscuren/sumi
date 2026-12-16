//! F8 incremental and F9 full diagnostics on the disposable image only. Each matching copy
//! completion releases exactly one more synthetic motion through Desk::input.
use super::*;
use sumi_proto::screen::{Input, Rect, ScreenInput};
use sumi_rt::{clock_get, vmo_create_charged, vmo_read, vmo_write};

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
    case: usize,
    count: usize,
    surface: Option<Surface>,
    start: u64,
    received: u64,
    read: u64,
    submitted: u64,
    copied: u64,
    submission: u64,
    samples: Vec<[u64; 6]>,
}

impl Stream {
    pub fn start(&mut self, epoch: u64, right_first: bool) {
        self.right_first = right_first;
        self.epoch = epoch;
    }
    pub fn active(&self) -> bool {
        self.epoch != 0
    }
    pub fn cancel(&mut self, desk: &mut Desk) {
        desk.force_full = false;
        desk.set_fixture(None);
        desk.fixture.clear();
        *self = Self::default();
    }
    pub fn next(&mut self, desk: &mut Desk, l: &AttachedDesktop) -> Result<(), Error> {
        if !self.active() || self.submitted != 0 {
            return Ok(());
        }
        let (w, h) = CASES[self.case];
        if self.count == 0 && w != 0 {
            let len = u64::from(w * h) * 4;
            let quota = quota_create(len.div_ceil(4096))?;
            let result = vmo_create_charged(quota, len);
            handle_close(quota)?;
            let vmo = Surface(result?);
            let mut row = vec![0xd8; w as usize * 4];
            for y in 0..h {
                row[0] = y as u8;
                vmo_write(vmo.0, u64::from(y * w) * 4, &row)?;
            }
            desk.fixture.resize((w * h) as usize, 0);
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
        self.received = clock_get();
        batch.input.events[0].time_ns = self.received;
        if self.count == WARM {
            self.start = self.received;
        }
        desk.input(l, &batch);
        self.read = 0;
        if let Some(vmo) = &self.surface {
            let data = &mut desk.fixture;
            // SAFETY: exclusive initialized u32 storage, all bit patterns valid.
            let bytes = unsafe {
                std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u8>(), data.len() * 4)
            };
            let before = clock_get();
            vmo_read(vmo.0, 0, bytes)?;
            self.read = clock_get() - before;
            desk.set_fixture(Some(Rect {
                x: if dx > 0 { 104 } else { 96 },
                y: 80,
                w,
                h,
            }));
        }
        Ok(())
    }
    pub fn submit(&mut self, frame: &SeatDamage) {
        if self.active() {
            self.copied += if self.count >= WARM {
                frame
                    .damage
                    .rects
                    .iter()
                    .map(|r| u64::from(r.w * r.h) * 4)
                    .sum::<u64>()
            } else {
                0
            };
            self.submission = frame.submission;
            self.submitted = clock_get();
        }
    }
    pub fn complete(
        &mut self,
        log: Handle,
        shown: &SeatShown,
        backend: Option<u64>,
        desk: &mut Desk,
    ) {
        if !self.active() || self.submitted == 0 || shown.submission != self.submission {
            return;
        }
        let end = shown.time_ns;
        // Keep the original four metrics comparable. Report an actual
        // backend observation only when negotiated. Neither is vblank.
        let completion = backend.unwrap_or(end);
        if self.count >= WARM {
            self.samples.push([
                self.read,
                self.submitted - self.received - self.read,
                end.saturating_sub(self.submitted),
                end.saturating_sub(self.received),
                completion.saturating_sub(end),
                completion.saturating_sub(self.received),
            ]);
        }
        self.submitted = 0;
        self.count += 1;
        if self.count == WARM + N {
            let (w, h) = CASES[self.case];
            let fps = N as u64 * 1_000_000_000 / end.saturating_sub(self.start).max(1);
            let _ = debug_format(
                log,
                format_args!(
                    "bench {w}x{h} frames={N} fps={fps} seat_bytes={} source_bytes={}",
                    self.copied / N as u64,
                    w * h * 4
                ),
            );
            let keys = [
                "read",
                "compose",
                "submit",
                "input",
                "backend",
                "input_to_backend",
            ];
            let count = if backend.is_some() { keys.len() } else { 4 };
            for (i, key) in keys[..count].iter().enumerate() {
                self.samples.sort_unstable_by_key(|s| s[i]);
                let _ = debug_format(
                    log,
                    format_args!(
                        "bench {key} us p50={} p95={} p99={} max={}",
                        (self.samples[N / 2 - 1][i] + self.samples[N / 2][i]) / 2000,
                        self.samples[(N * 95).div_ceil(100) - 1][i] / 1000,
                        self.samples[(N * 99).div_ceil(100) - 1][i] / 1000,
                        self.samples[N - 1][i] / 1000
                    ),
                );
            }
            self.case += 1;
            self.surface = None;
            self.samples.clear();
            self.copied = 0;
            self.count = 0;
            if self.case == CASES.len() {
                self.cancel(desk);
                let _ = debug_write(log, "bench complete");
            }
        }
    }
}
