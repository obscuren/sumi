//! One cursor command may be in flight, even across a seat switch. Keep
//! the desired cursor in the live scene and sample it again after credit
//! returns. A cursor acknowledgement never advances the presented scene.
use super::{Desk, Scene};
use sumi_proto::{
    BAD_MESSAGE, Status,
    window::{SeatState, seat},
};
use sumi_style::Rgb;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Cursor {
    x: u32,
    y: u32,
    ink: Rgb,
    paper: Rgb,
    buttons: u8,
    picking: bool,
}

impl From<&Scene> for Cursor {
    fn from(scene: &Scene) -> Self {
        let (ink, paper) = scene.cursor_colors();
        Self {
            x: scene.x,
            y: scene.y,
            ink,
            paper,
            buttons: scene.buttons,
            picking: scene.picking,
        }
    }
}

#[derive(Default)]
pub(super) struct Plane {
    generation: Option<u64>,
    pub active: bool,
    serial: u64,
    pending: Option<(u64, Cursor)>,
    shown: Option<Cursor>,
    retry: Option<(u64, u64)>,
}

impl Plane {
    pub fn disable(&mut self) {
        self.active = false;
        self.shown = None;
        self.retry = None;
    }

    pub fn advance(&mut self, state: &SeatState) {
        self.disable();
        self.active =
            self.generation.is_some() && state.enabled && state.foreground && state.watch.is_none();
    }

    pub fn position(&self) -> Option<(u32, u32, u8)> {
        self.shown.map(|p| (p.x, p.y, p.buttons))
    }

    #[cfg(feature = "desktop-tests")]
    pub fn idle(&self) -> bool {
        self.pending.is_none() && self.retry.is_none()
    }
}

impl Desk {
    pub fn with_seat(generation: u64, count: usize, version: u16) -> Result<Self, Status> {
        let mut desk = Self::with_pool(generation, count)?;
        match (version, count) {
            (1, 1) | (seat::VERSION | seat::DIRECT_VERSION, seat::SLOTS) => (),
            (seat::POINTER_VERSION, seat::SLOTS) => desk.plane.generation = Some(generation),
            _ => return Err(BAD_MESSAGE),
        }
        Ok(desk)
    }

    pub fn presentation_ready(&self) -> bool {
        self.presented
            .as_ref()
            .is_some_and(|s| !s.plane || self.plane.shown.is_some())
    }

    /// An isolated successful acknowledgement needs no compositor pass
    /// when both the image and the latest cursor are already on screen.
    pub fn pointer_settled(&self) -> bool {
        self.plane.active
            && self.plane.pending.is_none()
            && self.frames.is_idle()
            && self.scene.as_ref().is_some_and(|s| {
                self.plane.shown == Some(Cursor::from(s))
                    && self.presented.as_ref() == Some(&s.without_cursor())
            })
    }

    pub(super) fn software_pointer(&mut self) {
        self.plane.disable();
        // Keep visibility and all immutable submission records intact.
        // Each slot must be reconstructed before its next software use.
        self.contents.fill(None);
    }

    pub fn pointer_deadline(&self) -> u64 {
        self.plane.retry.map_or(u64::MAX, |(_, at)| at)
    }

    #[cfg(any(test, target_os = "sumi"))]
    fn desired_pointer(
        &mut self,
        now: &impl Fn() -> u64,
    ) -> Result<Option<Cursor>, sumi_abi::Error> {
        let plane = &mut self.plane;
        if !plane.active || plane.pending.is_some() || self.presented.is_none() {
            return Ok(None);
        }
        let cursor = Cursor::from(self.scene.as_ref().ok_or(sumi_abi::Error::Invalid)?);
        if plane.shown == Some(cursor) {
            plane.retry = None;
            return Ok(None);
        }
        if plane.retry.is_some_and(|(_, at)| now() < at) {
            return Ok(None);
        }
        Ok(Some(cursor))
    }

    /// Combine only commands ready in this turn. A published image is
    /// irrevocable, so any write failure carrying one ends the attachment.
    /// An unsent standalone cursor can be replaced while backpressured.
    #[cfg(any(test, target_os = "sumi"))]
    pub fn send_update(
        &mut self,
        frame: Option<seat::Submit>,
        buf: &mut [u8],
        now: impl Fn() -> u64,
        send: impl FnOnce(&[u8], Option<u64>) -> Result<(), sumi_abi::Error>,
    ) -> Result<(), sumi_abi::Error> {
        use sumi_abi::Error;
        let invalid = |_| Error::Invalid;
        let Some(cursor) = self.desired_pointer(&now)? else {
            if let Some(frame) = frame {
                let n = frame.encode(buf).map_err(invalid)?;
                return send(&buf[..n], None);
            }
            return Ok(());
        };
        let plane = &mut self.plane;
        let epoch = self.current.as_ref().ok_or(Error::Invalid)?.epoch;
        let serial = plane.serial.checked_add(1).ok_or(Error::Invalid)?;
        let rgb = |Rgb(r, g, b)| u32::from_be_bytes([0, r, g, b]);
        let request = seat::Pointer {
            generation: plane.generation.ok_or(Error::Invalid)?,
            epoch,
            serial,
            x: cursor.x,
            y: cursor.y,
            ink: rgb(cursor.ink),
            paper: rgb(cursor.paper),
            picking: cursor.picking,
        };
        let paired = frame.is_some();
        let n = match frame {
            Some(frame) => seat::SubmitPointer::new(frame, request).encode(buf),
            None => request.encode(buf),
        }
        .map_err(invalid)?;
        match send(&buf[..n], Some(serial)) {
            Ok(()) => {
                plane.serial = serial;
                plane.pending = Some((epoch, cursor));
                plane.retry = None;
                Ok(())
            }
            Err(Error::ShouldWait | Error::NoMemory) if !paired => {
                // As with client outboxes, bound retries even when memory
                // pressure leaves the channel signalling writable.
                let now = now();
                let since = plane.retry.map_or(now, |(since, _)| since);
                if now.saturating_sub(since) >= 2_000_000_000 {
                    return Err(Error::TimedOut);
                }
                plane.retry = Some((since, now.saturating_add(20_000_000)));
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// False only for a matching completion after withdrawal. Unsolicited
    /// or duplicate messages cannot consume a live pointer credit.
    pub fn pointer_done(&mut self, done: &seat::PointerDone) -> Result<bool, Status> {
        let plane = &mut self.plane;
        let (epoch, cursor) = plane.pending.ok_or(BAD_MESSAGE)?;
        if plane.generation != Some(done.generation)
            || done.epoch != epoch
            || done.serial != plane.serial
        {
            return Err(BAD_MESSAGE);
        }
        plane.pending = None;
        if !plane.active || self.current.as_ref().is_none_or(|s| s.epoch != epoch) {
            return Ok(false);
        }
        if done.presented {
            plane.shown = Some(cursor);
        } else {
            self.software_pointer();
        }
        Ok(true)
    }
}
