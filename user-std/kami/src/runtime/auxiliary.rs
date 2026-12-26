//! An additional root owns its input, configuration and frame state.
//! Registration and application lifecycle remain with the primary root.
use super::{draw::draw, *};
use sumi_proto::window::{Configure, OFF_DESK, VISIBLE};
use sumi_rt::clock_get;
use sumi_window::{Event as Wire, Window};

pub(super) struct Surface {
    window: Window,
    scene: Scene,
    config: Option<Configure>,
    active: bool,
    visibility: u8,
    text: bool,
    redraw: bool,
    more: bool,
    prepared: bool,
}

impl Surface {
    pub(super) fn new(window: Window, scene: Scene) -> Self {
        Self {
            window,
            scene,
            config: None,
            active: false,
            visibility: OFF_DESK,
            text: false,
            redraw: false,
            more: false,
            prepared: false,
        }
    }

    /// For somebody who asks what is in this window.
    pub(super) fn target(&mut self, session: u64) -> describing::Target<'_> {
        let shown = describing::Shown::new(self.config.as_ref(), self.visibility, self.more);
        describing::Target::new(&mut self.scene, session, self.window.identity(), shown)
    }

    pub(super) fn arm(&self, port: sumi_rt::Handle, key: u64) -> Result<()> {
        self.window.arm(port, key)?;
        Ok(())
    }

    /// It has events that `pump` has not looked at.
    pub(super) fn has_more(&self) -> bool {
        self.more
    }

    /// When to pump again even if nothing arrives. Synchronous surface requests can queue
    /// events inside Window, so after exhausting a batch that is at once.
    pub(super) fn wake_at(&self) -> u64 {
        if self.more {
            return 0;
        }
        self.window.wake_at().min(self.scene.wake_at())
    }

    pub(super) fn pump(
        &mut self,
        prepared: bool,
        describing: &mut describing::Describing,
        finding: &mut finding::Finding,
    ) -> Result<bool> {
        if prepared && !self.prepared {
            self.scene.cancel();
        }
        self.prepared = prepared;
        self.scene.tick(clock_get());
        for _ in 0..16 {
            if let Some(c) = &self.config {
                draw(
                    &mut self.window,
                    &mut self.scene,
                    c,
                    self.active,
                    &mut self.redraw,
                    &mut self.text,
                )?;
            }
            let Some(event) = self.window.poll()? else {
                self.more = false;
                return Ok(true);
            };
            picture(&mut self.scene, &event, clock_get());
            match event {
                Wire::Configure(c) => {
                    self.config = Some(c);
                    self.redraw = true;
                }
                Wire::Redraw | Wire::Discarded(_) => self.redraw = true,
                Wire::Focus(f) => {
                    self.active = f.focused;
                    if !self.active || f.reset {
                        self.scene.window_focus();
                    }
                    self.redraw = true;
                }
                Wire::Activity(a) => {
                    self.visibility = a.main_visibility;
                    if self.visibility != VISIBLE {
                        self.scene.cancel()
                    }
                    if self.visibility == OFF_DESK {
                        describing.hidden(self.window.identity().1);
                        finding.hidden(self.window.identity().1)
                    }
                }
                event @ (Wire::Input(_) | Wire::Ordered(_)) => {
                    input(&mut self.scene, event, prepared)?;
                }
                Wire::Close => return Ok(false),
                // Window has retired the pending commit. The next iteration
                // can now submit any redraw deferred while it was in flight.
                Wire::FrameDone(_) => (),
                _ => (),
            }
        }
        self.more = true;
        Ok(true)
    }

    pub(super) fn destroy(mut self, revoked: bool) {
        self.scene.close();
        let _ = retire_window(self.window, revoked, Window::destroy);
    }
}

/// A picture came on screen, or the desktop dropped it, and then nobody knows whether it did. The
/// input before this event was for the picture before.
pub(super) fn picture(scene: &mut Scene, event: &Wire, now: u64) {
    match event {
        Wire::FrameDone(_) => scene.picture_ended(true, now),
        Wire::Discarded(_) => scene.picture_ended(false, now),
        _ => (),
    }
}

pub(super) fn input(scene: &mut Scene, event: Wire, prepared: bool) -> Result<()> {
    match event {
        Wire::Input(b) => scene.take_input(b.events, Vec::new(), prepared),
        Wire::Ordered(b) => scene.take_input(b.events, b.edits, prepared),
        _ => Ok(()),
    }
}
