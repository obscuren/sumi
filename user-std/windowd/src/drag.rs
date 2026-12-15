//! Hit-test on the seat, never on a coordinate supplied by a client.
//! The broker can test one destination at a time. No public client sees
//! a foreign surface id or the pointer path across other applications.
use super::{Desk, Grab, Scene, state::Hit};
use sumi_proto::{
    Status, UNAVAILABLE,
    window::admission::{Evidence, Purpose},
};

#[derive(Clone, Copy)]
pub(super) struct Drag {
    source: u64,
    launch: u64,
    epoch: u64,
    serial: u64,
    until: u64,
    target: Option<u64>,
    claimed: bool,
}
fn hit(s: &Scene) -> Option<u64> {
    if s.menu.is_some() || super::pointer::Pointer::passive_at(s).is_some() {
        return None;
    }
    let l = s.layers.iter().rev().find(|l| {
        let g = l.image.geometry;
        g.takes_keys() && g.pick(s.x, s.y, false) != Hit::Desk
    })?;
    let id = l.image.surface;
    if l.image.geometry.pick(s.x, s.y, false) != Hit::Content
        || s.layers.iter().any(|other| {
            other
                .image
                .geometry
                .relative
                .is_some_and(|r| r.parent == id && r.modal)
        })
    {
        return None;
    }
    Some(id)
}
impl Drag {
    pub(super) fn release(&mut self, scene: &Scene, now: u64) -> bool {
        if self.target.is_some() || now >= self.until {
            return false;
        }
        self.target = hit(scene).filter(|id| *id != self.source);
        self.until = self.until.min(now.saturating_add(2_000_000_000));
        self.target.is_some()
    }
    pub(super) fn owns(&self, id: u64) -> bool {
        self.source == id || self.target == Some(id)
    }
}
impl Desk {
    pub fn drag_start(
        &mut self,
        id: u64,
        launch: u64,
        q: Evidence,
        now: u64,
    ) -> Result<(), Status> {
        // Keyboard::exchange already consumed the client's focus epoch.
        // Seat transitions have a separate, display-wide counter.
        let epoch = self.current.as_ref().ok_or(UNAVAILABLE)?.epoch;
        if q.purpose != Purpose::Drag
            || !self.accepts(epoch)
            || !self.focused(id)
            || !matches!(self.grab, Grab::Client(1))
            || self.pointer.mode != sumi_proto::window::FREE_POINTER
        {
            return Err(UNAVAILABLE);
        }
        self.drag = Some(Drag {
            source: id,
            launch,
            epoch,
            serial: q.serial,
            until: now.saturating_add(30_000_000_000),
            target: None,
            claimed: false,
        });
        Ok(())
    }
    /// For broker queries the epoch field carries the source launch.
    /// The seat epoch captured at drag start must still be current.
    pub fn drag_target(&mut self, id: u64, q: Evidence, now: u64) -> Result<(), Status> {
        let d = self.drag.ok_or(UNAVAILABLE)?;
        if (d.launch, d.serial) != (q.epoch, q.serial)
            || now >= d.until
            || !self.accepts(d.epoch)
            || !self.focused(d.source)
            || d.source == id
            || !self.visible(id)
        {
            return Err(UNAVAILABLE);
        }
        let s = self.scene.as_ref().ok_or(UNAVAILABLE)?;
        match q.purpose {
            Purpose::Hover
                if d.target.is_none()
                    && matches!(self.grab, Grab::Client(1))
                    && hit(s) == Some(id) =>
            {
                Ok(())
            }
            Purpose::Drop if d.target == Some(id) && !d.claimed => {
                self.drag.as_mut().unwrap().claimed = true;
                Ok(())
            }
            Purpose::Deliver if d.target == Some(id) && d.claimed => {
                self.drag = None;
                Ok(())
            }
            _ => Err(UNAVAILABLE),
        }
    }
}
