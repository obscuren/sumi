//! A second surface, polled by the same main thread as the document.
//! The port may deliver one stale packet after close. Keys never repeat.
use super::*;
use sumi_proto::window::{CreateChild, HELPER};
pub(super) struct Inspector {
    pub window: Window,
    pub armed: bool,
    serial: u64,
    size: (u32, u32),
    dirty: bool,
    alt: bool,
    epoch: Option<u64>,
}
impl Inspector {
    pub fn open(parent: &mut Window) -> Result<Self> {
        let req = CreateChild {
            parent: parent.identity().1,
            role: HELPER,
            modal: false,
            x: 400,
            y: 65,
            width: 240,
            height: 160,
            title: "Inspector".into(),
        };
        let window = parent.child(req.clone())?;
        if window.identity().0 != parent.identity().0
            || window.identity().1 == parent.identity().1
            || !matches!(parent.child(req), Err(sumi_proto::BUSY))
        {
            return Err(BAD_MESSAGE);
        }
        Ok(Self {
            window,
            armed: false,
            serial: 0,
            size: (0, 0),
            dirty: false,
            alt: true,
            epoch: None,
        })
    }
    pub fn step(&mut self, port: Handle, h: Handle) -> Result<bool> {
        for _ in 0..8 {
            let Some(e) = self.window.poll()? else { break };
            match e {
                WindowEvent::Close => return Ok(false),
                WindowEvent::Configure(c) => {
                    self.size = (c.width, c.height);
                    if self.serial == 0 {
                        // Each inspector is refused once. The log says it once
                        // for the launch.
                        self.window.exercise_shortage()?;
                    }
                    self.serial = c.serial;
                    self.dirty = true;
                }
                WindowEvent::Redraw | WindowEvent::Discarded(_) => self.dirty = true,
                WindowEvent::Focus(f) => self.epoch = f.focused.then_some(f.epoch),
                WindowEvent::Input(v) if Some(v.epoch) == self.epoch => {
                    for k in v.events {
                        if k.kind == KEY && k.value == 1 && k.code == 4 {
                            self.alt = !self.alt;
                            self.dirty = true;
                        }
                    }
                }
                WindowEvent::Gesture(g) if Some(g.epoch) == self.epoch => {
                    report(h, "inspector received its own gesture")?;
                }
                WindowEvent::FrameDone(f) => report(
                    h,
                    &format!(
                        "inspector frame {} surface {}",
                        f.commit,
                        self.window.identity().1
                    ),
                )?,
                _ => {}
            }
        }
        if self.dirty
            && self.serial != 0
            && self.window.prepare(self.serial)?
            && let Some(mut f) = self.window.frame()
        {
            crate::paint(f.pixels(), self.size, self.alt);
            match f.commit() {
                Ok(_) => self.dirty = false,
                Err(e) if self.window.not_yet(e) => {}
                Err(e) => return Err(e),
            }
        }
        if !self.armed {
            self.window.arm(port, self.window.identity().1)?;
            self.armed = true;
        }
        Ok(true)
    }
}
