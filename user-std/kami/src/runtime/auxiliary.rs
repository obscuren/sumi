//! An additional root owns its input, configuration and frame state.
//! Registration and application lifecycle remain with the primary root.
use super::*;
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

    /// Synchronous surface requests can queue events inside Window.
    /// After exhausting a batch the broker must poll again before sleeping.
    pub(super) fn needs_pump(&self) -> bool {
        self.more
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
                    self.active,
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

pub(super) fn draw(
    w: &mut Window,
    scene: &mut Scene,
    c: &Configure,
    active: bool,
    redraw: &mut bool,
    text: &mut TextMode,
) -> Result<()> {
    *redraw |= scene.update(c.width, c.height, c.scale)?;
    // windowd accepts text mode changes only on the active surface.
    if active && w.input_supported() {
        let wanted = TextMode::wanted(scene);
        while let Some(next) = text.next(wanted) {
            match w.set_text_input(next != TextMode::Off) {
                Ok(()) => *text = next,
                Err(sumi_proto::UNAVAILABLE) if w.connected() => break,
                Err(e) => return Err(e.into()),
            }
        }
    }
    if *redraw
        && match w.prepare_single(c.serial) {
            Err(sumi_proto::UNAVAILABLE) if w.connected() => false,
            result => result?,
        }
    {
        // Wait for the previous frame to retire before changing its caption.
        if scene.title_changed
            && let Some(title) = scene.window_title()
        {
            match w.set_title(title) {
                Ok(()) => scene.title_changed = false,
                Err(sumi_proto::BUSY) if w.connected() => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }
        let Some(mut frame) = w.frame() else {
            return Ok(());
        };
        let width = c.width * u32::from(c.scale);
        let mut canvas = Canvas::new(
            frame.pixels(),
            width,
            c.height * u32::from(c.scale),
            width as usize,
            c.scale,
            sumi_gfx::Format::Opaque,
        )
        .map_err(|_| Error::NoWindow)?;
        scene.paint(&mut canvas, active)?;
        // Focus and visibility are delivered separately. Retain the
        // invalidation if another window covered the frame meanwhile.
        match frame.commit() {
            Ok(_) => {
                scene.tree.picture_sent();
                *redraw = false
            }
            Err(sumi_proto::UNAVAILABLE) if w.connected() => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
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
