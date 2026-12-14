//! Milestone A: the desk is the only layer. A submitted buffer is
//! immutable until its own SeatShown, even after an epoch change.
use sumi_proto::screen::{Damage, Rect};
use sumi_proto::window::{AttachedDesktop, SeatDamage, SeatShown, SeatState};
use sumi_proto::{BAD_MESSAGE, Status};
use sumi_style::DESK;

pub const MAX_PAGES: u64 = 2194;
pub fn mapping_len(layout: &AttachedDesktop) -> Option<u64> {
    let bytes = u64::from(layout.stride)
        .checked_mul(u64::from(layout.height))?
        .checked_mul(4)?;
    (layout.stride >= layout.width && layout.width != 0 && bytes > 0 && bytes <= MAX_PAGES * 4096)
        .then_some(bytes)
}

#[derive(Default)]
pub struct Desk {
    current: Option<SeatState>,
    last: u64,
    outstanding: Option<(u64, u64)>,
    dirty: bool,
}
impl Desk {
    pub fn state(&mut self, state: SeatState) -> Result<(), Status> {
        if self
            .current
            .as_ref()
            .is_some_and(|s| s.epoch >= state.epoch)
        {
            return Err(BAD_MESSAGE);
        }
        self.dirty = state.enabled;
        self.current = Some(state);
        Ok(())
    }
    pub fn accepts(&self, epoch: u64) -> bool {
        self.current
            .as_ref()
            .is_some_and(|s| s.epoch == epoch && s.enabled)
    }
    pub fn shown(&mut self, msg: SeatShown) -> Result<bool, Status> {
        let Some((id, epoch)) = self.outstanding else {
            return Err(BAD_MESSAGE);
        };
        if id != msg.submission {
            return Err(BAD_MESSAGE);
        }
        self.outstanding = None;
        if !self.accepts(epoch) {
            return Ok(false);
        }
        self.dirty = !msg.presented;
        Ok(msg.presented)
    }

    pub fn paint(
        &mut self,
        layout: &AttachedDesktop,
        pixels: &mut [u32],
    ) -> Result<Option<SeatDamage>, Status> {
        if !self.dirty || self.outstanding.is_some() {
            return Ok(None);
        }
        let epoch = self.current.as_ref().ok_or(BAD_MESSAGE)?.epoch;
        if mapping_len(layout) != Some(pixels.len() as u64 * 4) {
            return Err(BAD_MESSAGE);
        }
        let pixel = sumi_blit::Format {
            red_shift: layout.red_shift,
            green_shift: layout.green_shift,
            blue_shift: layout.blue_shift,
        }
        .pixel(DESK.0, DESK.1, DESK.2);
        for row in pixels.chunks_exact_mut(layout.stride as usize) {
            row[..layout.width as usize].fill(pixel);
        }
        self.last = self.last.checked_add(1).ok_or(BAD_MESSAGE)?;
        self.outstanding = Some((self.last, epoch));
        self.dirty = false;
        Ok(Some(SeatDamage {
            epoch,
            submission: self.last,
            damage: Damage {
                rects: vec![Rect {
                    x: 0,
                    y: 0,
                    w: layout.width,
                    h: layout.height,
                }],
            },
        }))
    }
}
#[cfg(test)]
mod lifecycle;
#[cfg(test)]
mod tests;
