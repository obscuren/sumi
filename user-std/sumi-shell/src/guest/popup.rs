//! A transient keeps its own surface lease, including one outstanding
//! frame and one readiness registration. Retired keys are never reused.
use super::*;
use sumi_gfx::appearance::Theme;
use sumi_proto::window::{CreateChild, KEY, MOTION, POPUP};
pub(super) struct Popup {
    window: Window,
    menu: Menu,
    pub key: u64,
    pub armed: bool,
    dirty: bool,
    config: Option<u64>,
    shown: bool,
}
impl Popup {
    pub fn open(parent: &mut Window, menu: Menu, x: u32, key: u64) -> Result<Self> {
        let window = parent.child(CreateChild {
            parent: parent.identity().1,
            role: POPUP,
            modal: false,
            x,
            y: 0,
            width: Menu::WIDTH,
            height: menu.height(),
            title: "Menu".into(),
        })?;
        Ok(Self {
            window,
            menu,
            key,
            armed: false,
            dirty: true,
            config: None,
            shown: false,
        })
    }
    pub fn dismiss(self) {
        let _ = self.window.destroy();
    }
    pub fn pump(
        &mut self,
        bar: &Bar,
        text: &mut Text,
        theme: &Theme,
        port: Handle,
    ) -> Result<Option<Action>> {
        while let Some(e) = self.window.poll()? {
            match e {
                Event::Configure(c) => {
                    if c.width != Menu::WIDTH || c.height != self.menu.height() || c.scale != 1 {
                        return Err(BAD_MESSAGE);
                    }
                    self.config = Some(c.serial);
                    self.dirty = true;
                }
                Event::FrameDone(_) => self.shown = true,
                Event::Focus(s) if self.shown && !s.focused => return Ok(Some(Action::Redraw)),
                Event::Discarded(_) | Event::Redraw => self.dirty = true,
                Event::Close => return Ok(Some(Action::Redraw)),
                Event::Input(input) if self.shown => {
                    for k in input.events {
                        match (k.kind, k.code, k.value, k.position) {
                            (KEY, 0x29, 1, _) => return Ok(Some(Action::Redraw)),
                            (KEY, 0x28, 1, _) => {
                                return Ok(self.menu.choose(bar).or(Some(Action::Redraw)));
                            }
                            (KEY, 0x4f, 1 | 2, _) => self.menu.turn(1),
                            (KEY, 0x50, 1 | 2, _) => self.menu.turn(-1),
                            (KEY, 0x4a, 1, _) => self.menu.step(-(self.menu.selected as i32)),
                            (KEY, 0x4d, 1, _) => self
                                .menu
                                .step(self.menu.rows.len() as i32 - 1 - self.menu.selected as i32),
                            (KEY, 0x51, 1 | 2, _) => self.menu.step(1),
                            (KEY, 0x52, 1 | 2, _) => self.menu.step(-1),
                            (MOTION, _, _, Some((x, y))) => self.menu.hover(x, y),
                            (BUTTON, 1, v @ (0 | 1), Some((x, y))) => {
                                if let Some(action) = self.menu.click(bar, x, y, v == 1) {
                                    return Ok(Some(action));
                                }
                            }
                            _ => continue,
                        }
                        self.dirty = true;
                    }
                }
                _ => (),
            }
        }
        if self.dirty
            && let Some(serial) = self.config
            && self.window.prepare_single(serial)?
            && let Some(mut f) = self.window.frame()
        {
            self.menu
                .paint(f.pixels(), text, theme)
                .map_err(|_| BAD_MESSAGE)?;
            f.commit()?;
            self.dirty = false;
        }
        if !self.armed {
            self.window.arm(port, self.key)?;
            self.armed = true;
        }
        Ok(None)
    }
}
