//! Bounded F6 presentation. All reads are from a charged object to private
//! scratch. The only slice borrowed from the display is the destination.
use sumi_proto::window::{SeatDamage, SeatShown, SeatState, contained};
use sumi_proto::{BAD_MESSAGE, BUSY, Status};

pub const STRIP_BYTES: usize = 256 * 1024;
#[derive(Default)]
pub struct Presentation {
    last: u64,
    work: Option<SeatDamage>,
    rect: usize,
    row: usize,
    pub owed: Option<SeatShown>,
    /// Damage is handed to the display backend only after the last strip.
    pub completed: Option<sumi_proto::screen::Damage>,
    /// Successful source reads and destination writes for this submission.
    pub read_bytes: u64,
    pub written_bytes: u64,
}

impl Presentation {
    /// One replaceable state, one non-droppable outcome, one bounded input
    /// batch. A failed input write cancels held input via a newer epoch.
    pub fn flush<E>(
        &mut self,
        state: &mut crate::state::State,
        buf: &mut [u8],
        mut send: impl FnMut(&[u8]) -> Result<(), E>,
        invalid: impl Fn() -> E,
    ) -> Result<(), E> {
        if let Some(msg) = state.pending_state() {
            let n = msg.encode(buf).map_err(|_| invalid())?;
            send(&buf[..n])?;
            state.sent_state();
        }
        if let Some(msg) = &self.owed {
            let n = msg.encode(buf).map_err(|_| invalid())?;
            send(&buf[..n])?;
            self.owed = None;
        }
        if let Some(msg) = state.take_input() {
            let n = msg.encode(buf).map_err(|_| invalid())?;
            if let Err(e) = send(&buf[..n]) {
                state.input_lost();
                return Err(e);
            }
        }
        Ok(())
    }

    pub fn submit(
        &mut self,
        frame: SeatDamage,
        width: u32,
        height: u32,
        current: u64,
    ) -> Result<(), Status> {
        if self.work.is_some() || self.owed.is_some() {
            return Err(BUSY);
        }
        if frame.epoch > current
            || frame.submission <= self.last
            || !contained(&frame.damage, width, height)
        {
            return Err(BAD_MESSAGE);
        }
        self.last = frame.submission;
        self.read_bytes = 0;
        self.written_bytes = 0;
        self.work = Some(frame);
        self.rect = 0;
        self.row = 0;
        Ok(())
    }
    pub fn active(&self) -> bool {
        self.work.is_some()
    }

    /// One strip per port turn. Return true only if a frame was completed.
    /// No access to the trusted row even if a rectangle ends at the bottom.
    pub fn step(
        &mut self,
        state: &SeatState,
        target: Target<'_>,
        mut read: impl FnMut(u64, &mut [u8]) -> Result<(), Status>,
        now: impl FnOnce() -> u64,
    ) -> Result<bool, Status> {
        let Some(work) = self.work.as_ref() else {
            return Ok(false);
        };
        let current = work.epoch == state.epoch && state.enabled;
        if current {
            let r = work.damage.rects[self.rect];
            let Target {
                fb,
                pitch,
                width,
                visible_rows,
                scratch,
            } = target;
            let row_bytes = width
                .checked_mul(4)
                .filter(|n| *n != 0 && *n <= STRIP_BYTES)
                .ok_or(BAD_MESSAGE)?;
            let count = (STRIP_BYTES / row_bytes)
                .min(r.h as usize - self.row)
                .min(64);
            let start = r.y as usize + self.row;
            let x = r.x as usize;
            let end = x + r.w as usize;
            // A narrow rectangle must never fetch the gaps between rows.
            // Contiguous strips retain the single-read full repaint path.
            let span = r.w as usize;
            let visible = count.min(visible_rows.saturating_sub(start));
            let len = visible * span;
            scratch.resize(len, 0);
            // SAFETY: exactly len initialized u32 words, exclusively borrowed
            // until the kernel finishes the read. All bit patterns are valid.
            let bytes = unsafe {
                std::slice::from_raw_parts_mut(scratch.as_mut_ptr().cast::<u8>(), len * 4)
            };
            if span == width && visible != 0 {
                read((start * width * 4) as u64, bytes)?;
                self.read_bytes += bytes.len() as u64;
            } else {
                for (i, b) in bytes.chunks_exact_mut(span * 4).enumerate() {
                    read((((start + i) * width + x) * 4) as u64, b)?;
                    self.read_bytes += b.len() as u64;
                }
            }
            for row in 0..visible {
                let dst = (start + row) * pitch;
                let src = row * span;
                fb.get_mut(dst + x..dst + end)
                    .ok_or(BAD_MESSAGE)?
                    .copy_from_slice(&scratch[src..src + r.w as usize]);
            }
            self.written_bytes += (len * 4) as u64;
            self.row += count;
            if self.row == r.h as usize {
                self.row = 0;
                self.rect += 1;
            }
            if self.rect < work.damage.rects.len() {
                return Ok(false);
            }
        }
        let submission = work.submission;
        self.completed = self.work.take().filter(|_| current).map(|w| w.damage);
        self.owed = Some(SeatShown {
            submission,
            presented: current,
            time_ns: if current { now().max(1) } else { 0 },
        });
        Ok(true)
    }
}
pub struct Target<'a> {
    pub visible_rows: usize,
    pub fb: &'a mut [u32],
    pub pitch: usize,
    pub width: usize,
    pub scratch: &'a mut Vec<u32>,
}

/// Keep registration ownership separate from the lifetime of the raw seat.
/// Losing any acquisition drops all earlier resources, including the pair.
pub fn acquire<H, E>(
    create: impl FnOnce() -> Result<H, E>,
    reader: impl FnOnce(&H) -> Result<H, E>,
    writer: impl FnOnce(&H) -> Result<H, E>,
    pair: impl FnOnce() -> Result<(H, H), E>,
    watch: impl FnOnce(&H) -> Result<(), E>,
) -> Result<[H; 4], E> {
    let original = create()?;
    let read = reader(&original)?;
    let write = writer(&original)?;
    drop(original);
    let (our, their) = pair()?;
    watch(&our)?;
    Ok([read, our, write, their])
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::screen::{Damage, Rect};
    fn frame() -> SeatDamage {
        SeatDamage {
            epoch: 1,
            submission: 7,
            damage: Damage {
                rects: vec![Rect {
                    x: 1,
                    y: 0,
                    w: 2,
                    h: 3,
                }],
            },
        }
    }
    #[test]
    fn trusted_row_and_padding_remain_untouched() {
        let mut p = Presentation::default();
        p.submit(frame(), 4, 3, 1).unwrap();
        let mut fb = [42; 18];
        let state = SeatState {
            epoch: 1,
            foreground: true,
            enabled: true,
            watch: None,
        };
        p.step(
            &state,
            Target {
                fb: &mut fb,
                pitch: 6,
                width: 4,
                visible_rows: 2,
                scratch: &mut vec![],
            },
            |_, b| {
                b.fill(0);
                Ok(())
            },
            || 1,
        )
        .unwrap();
        assert_eq!((p.read_bytes, p.written_bytes), (16, 16));
        assert_eq!(&fb[12..], &[42; 6]);
    }
    #[test]
    fn padded_rows_and_epoch_changes() {
        let mut p = Presentation::default();
        let mut fb = [42; 24];
        let mut scratch = vec![];
        let state = SeatState {
            watch: None,
            epoch: 1,
            foreground: true,
            enabled: true,
        };
        let mut reads = vec![];
        assert_eq!(p.submit(frame(), 4, 2, 1), Err(BAD_MESSAGE));
        p.submit(frame(), 4, 3, 1).unwrap();
        assert_eq!(p.submit(frame(), 4, 3, 1), Err(BUSY));
        assert!(
            p.step(
                &state,
                Target {
                    fb: &mut fb,
                    pitch: 6,
                    width: 4,
                    visible_rows: 3,
                    scratch: &mut scratch
                },
                |offset, b| {
                    reads.push((offset, b.len()));
                    b.fill(0);
                    Ok(())
                },
                || 99
            )
            .unwrap()
        );
        assert_eq!((p.read_bytes, p.written_bytes), (24, 24));
        assert_eq!(reads, [(4, 8), (20, 8), (36, 8)]);
        for row in fb.chunks(6).take(3) {
            assert_eq!(row, [42, 0, 0, 42, 42, 42]);
        }
        assert_eq!(&fb[18..], &[42; 6]);
        assert_eq!(p.completed.take(), Some(frame().damage));
        assert_eq!(p.owed.take().unwrap().time_ns, 99);
        assert!(p.submit(frame(), 4, 3, 1).is_err());
        let mut next = frame();
        next.submission = 8;
        next.damage.rects[0].h = 100;
        p.submit(next, 1920, 100, 1).unwrap();
        let mut fb = vec![42; 1920 * 100];
        for epoch in 1..=2 {
            let state = SeatState { epoch, ..state };
            p.step(
                &state,
                Target {
                    fb: &mut fb,
                    pitch: 1920,
                    width: 1920,
                    visible_rows: 100,
                    scratch: &mut scratch,
                },
                |_, b| {
                    assert_eq!(epoch, 1);
                    assert!(b.len() <= STRIP_BYTES);
                    b.fill(0);
                    Ok(())
                },
                || 99,
            )
            .unwrap();
            assert!(p.completed.is_none());
        }
        assert_eq!(fb[1920 * 99 + 1], 42);
        assert!(!p.owed.unwrap().presented);
    }
    #[test]
    fn every_acquisition_failure_rolls_back() {
        use std::{cell::Cell, rc::Rc};
        for fail in 0..=5 {
            let counter = Rc::new(());
            let stage = Cell::new(0);
            let get = || {
                let i = stage.get();
                stage.set(i + 1);
                if fail == i {
                    Err(())
                } else {
                    Ok(counter.clone())
                }
            };
            let result = acquire(
                get,
                |_| get(),
                |_| get(),
                || Ok((get()?, counter.clone())),
                |_| get().map(drop),
            );
            assert_eq!(result.is_ok(), fail == 5);
            drop(result);
            assert_eq!(Rc::strong_count(&counter), 1);
        }
    }
}
