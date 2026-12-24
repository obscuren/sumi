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
    pressed_button: Option<u16>,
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
            pressed_button: None,
        })
    }
    /// When to call [`Self::pump`] again, even if nothing arrives.
    pub fn wake_at(&self) -> u64 {
        self.window.wake_at()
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
                // A frame from the previous menu can complete after a
                // dialog transition. Only accept answers after its replacement.
                Event::FrameDone(_) if !self.dirty => self.shown = true,
                Event::Focus(s) if self.shown && !s.focused => return Ok(Some(Action::Redraw)),
                Event::Discarded(_) | Event::Redraw => self.dirty = true,
                Event::Close => return Ok(Some(Action::Redraw)),
                Event::Input(input) if self.shown => {
                    for k in input.events {
                        if !self.shown {
                            break;
                        }
                        let action = match (k.kind, k.code, k.value, k.position) {
                            (KEY, 0x28, 1, _) => {
                                Some(self.menu.choose(bar).unwrap_or(Action::Redraw))
                            }
                            (BUTTON, button @ (1 | 2), v @ (0 | 1), Some((x, y))) => {
                                if v == 1 {
                                    self.pressed_button = Some(button);
                                } else if self.pressed_button.take() != Some(button) {
                                    continue;
                                }
                                let hit = self.menu.click(bar, x, y, v == 1);
                                if button == 2 {
                                    if let Some(Action::Favourite(rev, index, false)) = hit {
                                        self.menu.dialog(
                                            self.menu.rows[self.menu.selected].0.clone(),
                                            vec![
                                                (
                                                    "Remove from Sumi menu".into(),
                                                    Action::Favourite(rev, index, true),
                                                ),
                                                ("Cancel".into(), Action::Redraw),
                                            ],
                                        );
                                        self.shown = false;
                                    }
                                    None
                                } else {
                                    hit
                                }
                            }
                            _ => None,
                        };
                        if let Some(action) = action {
                            if action == Action::Power {
                                use sumi_exchange::program::SessionAction::*;
                                self.menu.dialog(
                                    "Shut down…".into(),
                                    vec![
                                        ("Shut down".into(), Action::Session(Shutdown)),
                                        ("Restart".into(), Action::Session(Restart)),
                                        ("Cancel".into(), Action::Redraw),
                                    ],
                                );
                                self.shown = false;
                                self.dirty = true;
                                break;
                            }
                            return Ok(Some(action));
                        }
                        match (k.kind, k.code, k.value, k.position) {
                            (KEY, 0x29, 1, _) => return Ok(Some(Action::Redraw)),
                            (KEY, 0x4f, 1 | 2, _) => self.menu.turn(1),
                            (KEY, 0x50, 1 | 2, _) => self.menu.turn(-1),
                            (KEY, 0x4a, 1, _) => self.menu.step(-(self.menu.selected as i32)),
                            (KEY, 0x4d, 1, _) => self
                                .menu
                                .step(self.menu.rows.len() as i32 - 1 - self.menu.selected as i32),
                            (KEY, 0x51, 1 | 2, _) => self.menu.step(1),
                            (KEY, 0x52, 1 | 2, _) => self.menu.step(-1),
                            (MOTION, sumi_proto::window::SCROLL, v, _) => self.menu.wheel(v),
                            (MOTION, _, _, Some((x, y))) => self.menu.hover(x, y),
                            (BUTTON, 1 | 2, _, _) => (),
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
            // If the picture was refused, `Redraw` comes when it can go.
            f.offer()?;
            self.dirty = false;
        }
        if !self.armed {
            self.window.arm(port, self.key)?;
            self.armed = true;
        }
        Ok(None)
    }
}
