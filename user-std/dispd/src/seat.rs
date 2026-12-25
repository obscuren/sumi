//! Bounded F6 presentation. All reads are from a charged object to private
//! scratch. The only slice borrowed from the display is the destination.
use sumi_proto::window::{SeatDamage, SeatShown, SeatState, contained, seat};
use sumi_proto::{BAD_MESSAGE, BUSY, Status};

/// How long `windowd` may read nothing while its channel is full. After that the desktop
/// is given up, with all its windows and what is not saved in them. A moving mouse fills
/// the channel in well under a second, and a person can go to a console meanwhile, so
/// there is no hurry.
const BLOCKED_NS: u64 = 10_000_000_000;

/// Since when `windowd` has read nothing, after a write that did not fit, or `None` if
/// that is too long. `sent`: a message before it did fit, so there was room and `windowd`
/// reads, if slowly.
pub fn blocked_since(before: Option<u64>, sent: bool, now: u64) -> Option<u64> {
    let since = before.filter(|_| !sent).unwrap_or(now);
    (now.saturating_sub(since) < BLOCKED_NS).then_some(since)
}

pub const STRIP_BYTES: usize = 256 * 1024;
#[derive(Clone, Copy)]
struct Loan {
    generation: u64,
    epoch: u64,
    slot: u8,
}

#[derive(Default)]
pub struct Presentation {
    pub pointer: Option<crate::pointer::Plane>,
    /// The slot of the last frame put on screen, by copy or by direct scanout (a direct frame
    /// the driver presented counts even if it was no longer current: it was scanned out):
    /// the desktop's last frame, from which `dispd` takes its frozen copy, once, when a
    /// dialog is first painted on F6 ([`crate::dialog::Frozen`]; phase 9.11 K1, decision 3,
    /// and K1d). The slot is the compositor's again once presented, so it is read only then,
    /// never again for that dialog.
    pub shown: Option<u8>,
    last: u64,
    // At most one active copy and one queued image. A slot stays busy
    // through the successful write of its release, including backpressure.
    loan: Option<Loan>,
    queued: Option<seat::Submit>,
    outcome_sent: bool,
    direct_done: bool,
    backend_ns: u64,
    work: Option<SeatDamage>,
    rect: usize,
    row: usize,
    pub owed: Option<SeatShown>,
    /// Damage is handed to the display backend only after the last strip.
    pub completed: Option<sumi_proto::screen::Damage>,
    /// Successful source reads and destination writes for this submission.
    pub read_bytes: u64,
    pub written_bytes: u64,
    #[cfg(feature = "desktop-tests")]
    pub copy_started_ns: u64,
    #[cfg(feature = "desktop-tests")]
    pub read_calls: u64,
    #[cfg(feature = "desktop-tests")]
    pub copy_epoch: u64,
}

impl Presentation {
    /// A complete CPU-published image can be loaned without reading
    /// any source pixels. The outstanding work stays here through the
    /// driver reply, including a concurrent seat withdrawal.
    pub fn direct(
        &self,
        state: &SeatState,
    ) -> Option<(crate::scanout::Frame, crate::scanout::DirectDamage)> {
        let loan = self.loan?;
        let work = self.work.as_ref()?;
        if !state.enabled
            || state.watch.is_some()
            || state.epoch != loan.epoch
            || self.rect != 0
            || self.row != 0
        {
            return None;
        }
        Some((
            crate::scanout::Frame {
                generation: loan.generation,
                epoch: loan.epoch,
                slot: loan.slot,
                submission: work.submission,
            },
            crate::scanout::DirectDamage::reduce(&work.damage.rects)?,
        ))
    }
    pub fn retire_direct(
        &mut self,
        frame: crate::scanout::Frame,
        shown: bool,
        ready: u64,
        now: u64,
    ) -> Result<(), Status> {
        self.retire_scanned(frame, shown, shown, ready, now)
    }

    /// As [`Self::retire_direct`], `shown` being presented and current, as the compositor is
    /// told, and `scanned` whether the driver presented it, current or not: then it is the
    /// frame on screen ([`Self::shown`]; phase 9.11 K1d).
    pub fn retire_scanned(
        &mut self,
        frame: crate::scanout::Frame,
        shown: bool,
        scanned: bool,
        ready: u64,
        now: u64,
    ) -> Result<(), Status> {
        self.check_direct(frame)?;
        self.finish_direct(frame, shown, scanned, ready, now);
        Ok(())
    }

    /// Only a single matching successful driver reply may complete a
    /// Post. Validate both credits before making either observable.
    pub fn retire_post(
        &mut self,
        frame: crate::scanout::Frame,
        ready: u64,
        now: u64,
    ) -> Result<seat::Pointer, Status> {
        self.check_direct(frame)?;
        let p = self
            .pointer
            .as_mut()
            .ok_or(BAD_MESSAGE)?
            .finish_post(frame, ready, now)?;
        self.finish_direct(frame, true, true, ready, now);
        Ok(p)
    }

    fn check_direct(&self, frame: crate::scanout::Frame) -> Result<(), Status> {
        let loan = self.loan.ok_or(BAD_MESSAGE)?;
        let work = self.work.as_ref().ok_or(BAD_MESSAGE)?;
        if (loan.generation, loan.epoch, loan.slot, work.submission)
            != (frame.generation, frame.epoch, frame.slot, frame.submission)
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }

    fn finish_direct(
        &mut self,
        frame: crate::scanout::Frame,
        shown: bool,
        scanned: bool,
        ready: u64,
        now: u64,
    ) {
        self.work = None;
        self.owed = Some(SeatShown {
            submission: frame.submission,
            presented: shown,
            time_ns: if shown { ready.max(1) } else { 0 },
        });
        self.finished(now);
        self.direct_done = shown;
        // Phase 9.11 K1d: a frame the driver presented after a dialog revoked the seat is
        // still the picture on screen until the private image replaces it.
        if shown || scanned {
            self.shown = Some(frame.slot);
        }
        if shown && let Some(plane) = &mut self.pointer {
            plane.displayed(frame.epoch);
        }
    }
    pub fn waiting_for_backend(&self) -> bool {
        self.owed
            .as_ref()
            .is_some_and(|s| s.presented && self.backend_ns == 0)
    }
    pub fn backend_lost(&mut self) {
        if let Some(s) = self.owed.as_mut()
            && !self.outcome_sent
        {
            self.direct_done = false;
            s.presented = false;
            s.time_ns = 0;
            self.backend_ns = 0;
        }
    }

    /// One replaceable state, ordered completion and release, then all input
    /// that waits, in parts. What a full channel does not take goes on waiting.
    pub fn flush<E>(
        &mut self,
        state: &mut crate::state::State,
        buf: &mut [u8],
        mut send: impl FnMut(&[u8]) -> Result<(), E>,
        invalid: impl Fn() -> E,
    ) -> Result<(), E> {
        self.flush_ready(state, buf, &mut send, invalid, true)
    }

    /// A failed publish revokes the seat before the next control write.
    /// Until the loop consumes the loss, even a queued input batch still
    /// belongs to the old epoch. Leave backpressure and all credits intact.
    pub fn flush_control<E>(
        &mut self,
        loss_pending: bool,
        state: &mut crate::state::State,
        buf: &mut [u8],
        send: impl FnMut(&[u8]) -> Result<(), E>,
        invalid: impl Fn() -> E,
    ) -> Result<bool, E> {
        if loss_pending {
            return Ok(false);
        }
        self.flush_ready(state, buf, send, invalid, false)
            .map(|()| true)
    }

    /// Even during DMA, publish newer state and drain bounded input.
    /// No outcome or release can cross the outstanding reader.
    pub fn flush_ready<E>(
        &mut self,
        state: &mut crate::state::State,
        buf: &mut [u8],
        mut send: impl FnMut(&[u8]) -> Result<(), E>,
        invalid: impl Fn() -> E,
        ready: bool,
    ) -> Result<(), E> {
        if let Some(msg) = state.pending_state() {
            let n = msg.encode(buf).map_err(|_| invalid())?;
            send(&buf[..n])?;
            state.sent_state();
        }
        if ready && let Some(msg) = &self.owed {
            if let Some(Loan {
                generation,
                epoch,
                slot,
            }) = self.loan
            {
                let submission = msg.submission;
                if self.direct_done {
                    // A validated direct completion retired the last DMA
                    // reader. One atomic write conveys both independent
                    // facts. Neither is consumed if the channel is full.
                    let frame = seat::DirectDone {
                        generation,
                        epoch,
                        slot,
                        submission,
                        ready_ns: msg.time_ns,
                        backend_ns: self.backend_ns,
                        released_ns: self.backend_ns,
                    };
                    let joined = match self.pointer.as_mut() {
                        Some(plane) => plane.flush_post(&frame, buf, &mut send, &invalid)?,
                        None => false,
                    };
                    if !joined {
                        let n = frame.encode(buf).map_err(|_| invalid())?;
                        send(&buf[..n])?;
                    }
                    self.direct_done = false;
                } else {
                    if !self.outcome_sent {
                        let event = seat::Outcome {
                            generation,
                            epoch,
                            slot,
                            submission,
                            presented: msg.presented,
                            copy_ns: msg.time_ns,
                            backend_ns: self.backend_ns,
                        };
                        let n = event.encode(buf).map_err(|_| invalid())?;
                        send(&buf[..n])?;
                        self.outcome_sent = true;
                    }
                    let n = seat::Release {
                        generation,
                        epoch,
                        slot,
                        submission,
                    }
                    .encode(buf)
                    .map_err(|_| invalid())?;
                    send(&buf[..n])?;
                    self.outcome_sent = false;
                }
                self.loan = None;
            } else {
                let n = msg.encode(buf).map_err(|_| invalid())?;
                send(&buf[..n])?;
            }
            self.owed = None;
            if let Some(next) = self.queued.take() {
                self.begin_loan(next);
            }
        }
        if let Some(plane) = &mut self.pointer {
            plane.flush(buf, &mut send, &invalid)?;
        }
        while let Some(msg) = state.take_input() {
            let n = msg.encode(buf).map_err(|_| invalid())?;
            if let Err(e) = send(&buf[..n]) {
                state.untake_input(msg);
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
        self.begin(frame);
        Ok(())
    }

    pub fn enqueue(
        &mut self,
        frame: seat::Submit,
        generation: u64,
        width: u32,
        height: u32,
        current: u64,
    ) -> Result<(), Status> {
        self.enqueue_with_pointer(frame, None, generation, width, height, current)
    }

    pub fn enqueue_with_pointer(
        &mut self,
        frame: seat::Submit,
        pointer: Option<seat::Pointer>,
        generation: u64,
        width: u32,
        height: u32,
        current: u64,
    ) -> Result<(), Status> {
        if generation == 0
            || frame.generation != generation
            || frame.epoch == 0
            || frame.epoch > current
            || frame.submission <= self.last
            || frame.slot as usize >= seat::SLOTS
            || !contained(&frame.damage, width, height)
        {
            return Err(BAD_MESSAGE);
        }
        if self.queued.is_some()
            || self.loan.is_some_and(|p| p.slot == frame.slot)
            || (self.loan.is_none() && (self.work.is_some() || self.owed.is_some()))
        {
            return Err(BUSY);
        }
        // All image validation precedes pointer reservation. No fallible
        // operation remains after either credit changes hands.
        if let Some(p) = pointer {
            if frame.epoch != p.epoch {
                return Err(BAD_MESSAGE);
            }
            self.pointer.as_mut().ok_or(BAD_MESSAGE)?.enqueue_for(
                p,
                generation,
                current,
                (width, height),
                Some(frame.submission),
            )?;
        }
        self.last = frame.submission;
        if self.loan.is_some() {
            self.queued = Some(frame);
        } else {
            self.begin_loan(frame);
        }
        Ok(())
    }

    pub fn pointer_ready(&self) -> bool {
        self.owed.is_none()
            && self
                .pointer
                .as_ref()
                .is_some_and(|p| p.ready_for(self.work.as_ref().map(|w| w.submission)))
    }

    fn begin_loan(&mut self, frame: seat::Submit) {
        self.loan = Some(Loan {
            generation: frame.generation,
            epoch: frame.epoch,
            slot: frame.slot,
        });
        self.begin(SeatDamage {
            epoch: frame.epoch,
            submission: frame.submission,
            damage: frame.damage,
        });
    }

    pub fn slot(&self) -> usize {
        self.loan.map_or(0, |p| p.slot as usize)
    }

    /// The copy clock and backend completion are separate observations.
    /// Retries preserve the original timestamps.
    pub fn finished(&mut self, now: u64) {
        if let Some(shown) = self.owed.as_ref().filter(|s| s.presented)
            && self.backend_ns == 0
        {
            self.backend_ns = now.max(shown.time_ns);
        }
    }

    fn begin(&mut self, frame: SeatDamage) {
        self.backend_ns = 0;
        self.read_bytes = 0;
        self.written_bytes = 0;
        #[cfg(feature = "desktop-tests")]
        {
            self.read_calls = 0;
            self.copy_started_ns = 0;
            self.copy_epoch = frame.epoch;
        }
        self.work = Some(frame);
        self.rect = 0;
        self.row = 0;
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
        now: impl Fn() -> u64,
    ) -> Result<bool, Status> {
        let Some(work) = self.work.as_ref() else {
            return Ok(false);
        };
        let current = work.epoch == state.epoch && state.enabled;
        if current {
            #[cfg(feature = "desktop-tests")]
            if self.rect == 0 && self.row == 0 {
                self.copy_started_ns = now();
            }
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
            #[cfg(feature = "desktop-tests")]
            let mut read = |offset, bytes: &mut [u8]| {
                read(offset, bytes)?;
                self.read_calls += 1;
                Ok::<_, Status>(())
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
        if current {
            // In copy mode only the damage was copied, so this assumes the compositor keeps
            // each slot whole (as `windowd` does, repairing a slot from its own history):
            // the slot then holds the complete frame the dialog backdrop's frozen copy is
            // taken from. A compositor drawing only damage into a slot would give a backdrop
            // with stale areas (A7, D7j).
            self.shown = Some(self.slot() as u8);
        }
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
pub fn acquire_pool<H, E>(
    count: usize,
    mut create: impl FnMut() -> Result<H, E>,
    mut reader: impl FnMut(&H) -> Result<H, E>,
    mut writer: impl FnMut(&H) -> Result<H, E>,
    pair: impl FnOnce() -> Result<(H, H), E>,
    watch: impl FnOnce(&H) -> Result<(), E>,
) -> Result<(Vec<H>, H, Vec<H>), E> {
    let mut reads = Vec::with_capacity(count);
    let mut writes = Vec::with_capacity(count + 1);
    for _ in 0..count {
        let vmo = create()?;
        reads.push(reader(&vmo)?);
        writes.push(writer(&vmo)?);
    }
    let (our, their) = pair()?;
    watch(&our)?;
    writes.push(their);
    Ok((reads, our, writes))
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
    /// Phase 9.11 K1 (decision 3): the slot of the last frame presented is kept, by copy and
    /// by direct scanout, and a frame not presented (a covered seat) leaves it.
    #[test]
    fn the_last_presented_slot_is_kept() {
        let state = SeatState {
            epoch: 1,
            foreground: true,
            enabled: true,
            watch: None,
        };
        let submit = |submission, slot| seat::Submit {
            generation: 7,
            epoch: 1,
            slot,
            submission,
            damage: frame().damage,
        };
        let mut p = Presentation::default();
        assert_eq!(p.shown, None);
        p.enqueue(submit(1, 1), 7, 4, 3, 1).unwrap();
        let mut fb = [0; 12];
        let mut step = |p: &mut Presentation, state: &SeatState| {
            p.step(
                state,
                Target {
                    fb: &mut fb,
                    pitch: 4,
                    width: 4,
                    visible_rows: 3,
                    scratch: &mut vec![],
                },
                |_, b| {
                    b.fill(1);
                    Ok(())
                },
                || 5,
            )
            .unwrap()
        };
        assert!(step(&mut p, &state));
        assert_eq!(p.shown, Some(1), "copied");
        // Covered: not presented, the last slot stays.
        let mut q = Presentation {
            shown: Some(1),
            ..Default::default()
        };
        q.enqueue(submit(2, 0), 7, 4, 3, 1).unwrap();
        let covered = SeatState {
            enabled: false,
            ..state
        };
        assert!(step(&mut q, &covered));
        assert_eq!(q.shown, Some(1));
        // Direct scanout: a shown frame's slot, not one that was not shown. A frame the
        // driver presented after the seat was revoked (a dialog went up) was scanned out:
        // it is the frame on screen, though the compositor is told it was not presented.
        for (shown, scanned, expect) in [
            (true, true, Some(0)),
            (false, false, Some(1)),
            (false, true, Some(0)),
        ] {
            let mut d = Presentation {
                shown: Some(1),
                ..Default::default()
            };
            d.enqueue(submit(3, 0), 7, 4, 3, 1).unwrap();
            let (f, _) = d.direct(&state).unwrap();
            d.retire_scanned(f, shown, scanned, 1, 2).unwrap();
            assert_eq!(d.shown, expect);
            assert_eq!(d.owed.as_ref().unwrap().presented, shown);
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
        #[cfg(feature = "desktop-tests")]
        assert_eq!((p.copy_started_ns, p.read_calls, p.copy_epoch), (99, 3, 1));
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
        for fail in 0..=8 {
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
            let result = acquire_pool(
                2,
                get,
                |_| get(),
                |_| get(),
                || Ok((get()?, counter.clone())),
                |_| get().map(drop),
            );
            assert_eq!(result.is_ok(), fail == 8);
            drop(result);
            assert_eq!(Rc::strong_count(&counter), 1);
        }
    }
}
