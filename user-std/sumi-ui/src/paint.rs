use super::*;
use sumi_gfx::{
    Canvas, Color,
    text::{self, Face, Line, Text},
};
impl Node {
    pub(super) fn first_row(&self) -> usize {
        self.scroll as usize
    }
    pub(super) fn reveal_row(&mut self) {
        let selected = self
            .rows
            .iter()
            .position(|p| Some(p.0) == self.chosen)
            .unwrap_or(0);
        let visible = (self.rect.h / self.line_height).max(1) as usize;
        self.scroll = self
            .first_row()
            .min(self.rows.len().saturating_sub(visible))
            .clamp((selected + 1).saturating_sub(visible), selected) as u32;
    }
}
impl Tree {
    pub fn items(&mut self, id: Id, entries: &[(Id, &str)]) -> Result<(), Error> {
        let n = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if !matches!(n.kind, Kind::Menu | Kind::List) {
            return Err(Error::Invalid);
        }
        let mut keys = BTreeSet::new();
        if entries.len() > 256
            || entries.iter().any(|&(key, label)| {
                key == 0
                    || !keys.insert(key)
                    || label.len() > 256
                    || label.chars().any(char::is_control)
            })
        {
            return Err(Error::Invalid);
        }
        n.chosen = n.chosen.filter(|k| keys.contains(k));
        n.rows = entries.iter().map(|&(k, l)| (k, l.to_owned())).collect();
        self.invalidate();
        Ok(())
    }
    pub fn highlight(&mut self, id: Id, keys: &[Id]) -> Result<(), Error> {
        let n = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if n.kind != Kind::List || keys.len() > 256 {
            return Err(Error::Invalid);
        }
        n.highlighted = Some(keys.iter().copied().collect());
        self.mark(self.nodes[&id].clip);
        Ok(())
    }
    pub fn chosen(&self, id: Id) -> Option<Id> {
        self.nodes.get(&id)?.chosen
    }
    pub fn choose(&mut self, back: bool) -> Option<Id> {
        let id = self.focus?;
        let n = self.nodes.get_mut(&id)?;
        let len = n.rows.len();
        if len == 0 {
            return None;
        }
        let at = n.rows.iter().position(|(key, _)| Some(*key) == n.chosen);
        let next = if back {
            (at.unwrap_or(0) + len - 1) % len
        } else {
            at.map_or(0, |i| (i + 1) % len)
        };
        n.chosen = Some(n.rows[next].0);
        n.reveal_row();
        self.mark(self.nodes[&id].clip);
        self.chosen(id)
    }
    /// Paint a fresh lease. For retained pixels the caller may restrict
    /// the canvas to the union of damage since that buffer was released.
    pub fn paint(
        &self,
        c: &mut Canvas<'_>,
        text: &mut Text,
        s: &Snapshot,
        active: bool,
        mut custom: impl FnMut(Id, Rect, &mut Canvas<'_>),
    ) -> Result<(), Error> {
        let scale = c.scale();
        if self.needs_layout || self.snapshot != Some((s.session, s.revision, scale)) {
            return Err(Error::Invalid);
        }
        let theme = &s.theme;
        let rgb = Color::rgb;
        let mut order = Vec::new();
        self.order(self.root, &mut order);
        let line = |str: &str| -> Result<Line, Error> {
            text::layout(str, Face::Ui, theme.ui_size, scale).map_err(|_| Error::Text)
        };
        let width = |str: &str| -> Result<i32, Error> {
            Ok(line(str)?.width().div_ceil(scale as u32) as i32)
        };
        let height = line("M")?.height().div_ceil(scale as u32);
        let gap = i32::from(theme.spacing);
        c.fill(self.viewport, rgb(theme.face));
        for id in order {
            let n = &self.nodes[&id];
            if n.clip.w == 0 || n.clip.h == 0 {
                continue;
            }
            let r = n.rect;
            let enabled = self.active(id);
            let focused = active && self.focus == Some(id);
            let ink = rgb(if enabled {
                theme.ink
            } else {
                theme.inactive_text
            });
            let light = rgb(theme.light);
            let dark = rgb(theme.shadow);
            let y = r.y + r.h.saturating_sub(height) as i32 / 2;
            c.with_clip(n.clip, |c| -> Result<(), Error> {
                let mut draw = |c: &mut Canvas<'_>, label: &str, x, y, color| {
                    text.draw(c, (x, y), &line(label)?, color)
                        .map_err(|_| Error::Text)
                };
                match n.kind {
                    Kind::Button | Kind::Label => {
                        let w = width(&n.label)? as u32;
                        let mut x = r.x + s.locale.leading(r.w, w, 0) as i32;
                        if n.kind == Kind::Button {
                            let down = self.pressed == Some(id) && active;
                            c.fill(r, rgb(if down { theme.pressed } else { theme.face }));
                            if down {
                                c.bevel(r, dark, light)
                            } else {
                                c.bevel(r, light, dark)
                            }
                            x = r.x + r.w.saturating_sub(w) as i32 / 2 + i32::from(down);
                        }
                        draw(c, &n.label, x, y, ink)?
                    }
                    Kind::Field | Kind::Secret => {
                        c.fill(r, rgb(if enabled { theme.paper } else { theme.face }));
                        c.bevel(r, dark, light);
                        let d = n.field.display(n.kind == Kind::Secret);
                        let cursor = width(&d.text[..d.caret])?;
                        let inner = Rect::new(
                            r.x + gap,
                            r.y + 1,
                            r.w.saturating_sub((gap * 2) as u32),
                            r.h.saturating_sub(2),
                        );
                        let x = inner.x - (cursor + 1 - inner.w as i32).max(0);
                        c.with_clip(inner, |c| -> Result<(), Error> {
                            let a = width(&d.text[..d.range.start])?;
                            let b = width(&d.text[..d.range.end])?;
                            if b > a {
                                if d.composing {
                                    c.fill(
                                        Rect::new(x + a, y + height as i32 - 1, (b - a) as u32, 1),
                                        ink,
                                    )
                                } else {
                                    c.fill(
                                        Rect::new(x + a, y, (b - a) as u32, height),
                                        rgb(if focused {
                                            theme.pressed
                                        } else {
                                            theme.inactive
                                        }),
                                    )
                                }
                            }
                            draw(c, &d.text, x, y, ink)?;
                            if focused {
                                c.fill(Rect::new(x + cursor, y, 1, height), ink)
                            }
                            Ok(())
                        })?
                    }
                    Kind::List | Kind::Menu => {
                        c.fill(r, rgb(theme.paper));
                        for (row, (key, label)) in n.rows.iter().skip(n.first_row()).enumerate() {
                            let offset = row as u32 * n.line_height;
                            if offset >= r.h {
                                break;
                            }
                            let y = r.y + offset as i32;
                            let selected = n
                                .highlighted
                                .as_ref()
                                .map_or(n.chosen == Some(*key), |set| set.contains(key));
                            if selected {
                                c.fill(
                                    Rect::new(r.x, y, r.w, n.line_height),
                                    rgb(if focused { theme.title } else { theme.inactive }),
                                )
                            }
                            draw(
                                c,
                                label,
                                r.x + gap,
                                y + gap,
                                if selected && focused {
                                    rgb(theme.title_text)
                                } else {
                                    ink
                                },
                            )?;
                        }
                        c.outline(r, dark)
                    }
                    Kind::Canvas => custom(id, r, c),
                    Kind::Dialog => c.bevel(r, light, dark),
                    _ => {}
                }
                if focused {
                    c.outline(r, rgb(theme.seal))
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}
