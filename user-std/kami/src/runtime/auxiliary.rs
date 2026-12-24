//! An additional root owns its input, configuration and frame state.
//! Registration and application lifecycle remain with the primary root.
use super::{draw::draw, *};
use sumi_proto::window::{Configure, VISIBLE};
use sumi_window::{Event as Wire, Window};

pub(super) struct Surface {
    window: Window,
    scene: Scene,
    config: Option<Configure>,
    active: bool,
    text: TextMode,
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
            text: TextMode::Off,
            redraw: false,
            more: false,
            prepared: false,
        }
    }

    pub(super) fn arm(&self, port: sumi_rt::Handle, key: u64) -> Result<()> {
        self.window.arm(port, key)?;
        Ok(())
    }

    /// When to pump again even if nothing arrives. Synchronous surface requests can queue
    /// events inside Window, so after exhausting a batch that is at once.
    pub(super) fn wake_at(&self) -> u64 {
        if self.more { 0 } else { self.window.wake_at() }
    }

    pub(super) fn pump(&mut self, prepared: bool) -> Result<bool> {
        if prepared && !self.prepared {
            self.scene.cancel();
        }
        self.prepared = prepared;
        for _ in 0..16 {
            if let Some(c) = &self.config {
                draw(
                    &mut self.window,
                    &mut self.scene,
                    c,
                    (self.active, false),
                    &mut self.redraw,
                    &mut self.text,
                )?;
            }
            let Some(event) = self.window.poll()? else {
                self.more = false;
                return Ok(true);
            };
            picture(&mut self.scene, &event);
            match event {
                Wire::Configure(c) => {
                    self.config = Some(c);
                    self.redraw = true;
                }
                Wire::Redraw | Wire::Discarded(_) => self.redraw = true,
                Wire::Focus(f) => {
                    self.active = f.focused;
                    if !self.active || f.reset {
                        self.scene.cancel();
                    }
                    self.redraw = true;
                }
                Wire::Activity(a) if a.main_visibility != VISIBLE => self.scene.cancel(),
                event @ (Wire::Input(_) | Wire::Ordered(_)) if !prepared => {
                    input(&mut self.scene, event)?;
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
pub(super) fn picture(scene: &mut Scene, event: &Wire) {
    match event {
        Wire::FrameDone(_) => scene.tree.picture_ended(true),
        Wire::Discarded(_) => scene.tree.picture_ended(false),
        _ => (),
    }
}

pub(super) fn input(scene: &mut Scene, event: Wire) -> Result<()> {
    match event {
        Wire::Input(b) => scene.dispatch_input(b.events, Vec::new()),
        Wire::Ordered(b) => scene.dispatch_input(b.events, b.edits),
        _ => Ok(()),
    }
}
