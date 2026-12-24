//! Keyboard-driven gallery pages. The snapshots are local to the fixture.
use kami::{Button, Row, Scene};
use std::cell::Cell;
use std::rc::Rc;
use sumi_gfx::{Canvas, Color, Format, appearance::Appearance, text::Text};
use sumi_ui::{
    Edit, Kind, Node, Tree,
    semantics::{PRESS, Publisher, Role, Surface},
};

pub struct Pages {
    buttons: Scene,
    saves: Rc<Cell<u32>>,
    style: Appearance,
    secret: Option<Tree>,
    publisher: Publisher,
}

impl Pages {
    pub fn new(generation: u64, window: u64) -> Self {
        let saves = Rc::new(Cell::new(0));
        let count = saves.clone();
        let buttons = Scene::new(move |env| {
            let count = count.clone();
            let labels = [
                ("en", "save", "Save"),
                ("nl", "save", "Opslaan"),
                ("nl", "cancel", "Annuleren"),
                ("ar", "save", "حفظ التغييرات"),
                ("en", "cancel", "Cancel"),
                ("ar-EG", "cancel", "إلغاء"),
            ];
            Row::new((
                Button::new(env.locale.text("save", &labels), move || {
                    count.set(count.get() + 1)
                })
                .key(10),
                Button::new(env.locale.text("cancel", &labels), || {}).key(20),
            ))
        });
        Self {
            buttons,
            saves,
            style: Appearance::new(1),
            secret: None,
            publisher: Publisher::new(Surface {
                session: 1,
                generation,
                window,
            }),
        }
    }
    pub fn key(&mut self, code: u16) -> Result<bool, ()> {
        match code {
            0x2b => {
                self.buttons.key(code, 0, false);
                if self.buttons.focused() != self.buttons.id(10) {
                    return Err(());
                }
            }
            0x11 => {
                self.style.update(1, 2, "locale=nl-NL").map_err(|_| ())?;
                self.buttons.environment(self.style.snapshot());
            }
            0x15 => {
                self.style.update(1, 3, "locale=ar-EG").map_err(|_| ())?;
                if !self.style.snapshot().locale.rtl() {
                    return Err(());
                }
                self.buttons.environment(self.style.snapshot());
            }
            0x28 => {
                self.buttons.key(code, 0, false);
                if self.saves.get() != 1 {
                    return Err(());
                }
            }
            0x0c if self.saves.get() == 1 => {
                let env = self.style.snapshot();
                let label = env
                    .locale
                    .text("password", &[("ar", "password", "كلمة المرور")]);
                let mut tree = Tree::new(1, Kind::Column).map_err(|_| ())?;
                tree.add(1, Node::new(2, Kind::Label).label(label))
                    .map_err(|_| ())?;
                tree.add(1, Node::new(3, Kind::Secret).label(label))
                    .map_err(|_| ())?;
                tree.focus(3).map_err(|_| ())?;
                self.secret = Some(tree);
            }
            0x09 => {
                let tree = self.secret.as_mut().ok_or(())?;
                let before = self
                    .publisher
                    .publish(tree)
                    .map_err(|_| ())?
                    .parts()
                    .map_err(|_| ())?;
                tree.edit(Edit::Insert("f")).map_err(|_| ())?;
                tree.edit(Edit::SelectAll).map_err(|_| ())?;
                let after = self.publisher.publish(tree).map_err(|_| ())?;
                let field = after.nodes.iter().find(|n| n.id == 3).ok_or(())?;
                if !field.focused
                    || field.role != Role::Secret
                    || field.value.is_some()
                    || field.label != "كلمة المرور"
                    || after.parts().map_err(|_| ())? != before
                    || tree.selection(3).is_some()
                    || tree.take_secret(3).map_err(|_| ())? != "f"
                {
                    return Err(());
                }
            }
            // The controller also sends the F4 close shortcut to the window.
            // Leave unrelated keys to the normal window event path.
            _ => return Ok(false),
        }
        Ok(true)
    }
    pub fn render(
        &mut self,
        px: &mut [u32],
        w: u32,
        h: u32,
        scale: u8,
        text: &mut Text,
    ) -> Result<(), ()> {
        let mut canvas =
            Canvas::new(px, w, h, w as usize, scale, Format::Opaque).map_err(|_| ())?;
        let env = self.style.snapshot();
        canvas.clear(Color::rgb(env.theme.face));
        let (w, h) = (w / u32::from(scale), h / u32::from(scale));
        if let Some(tree) = &mut self.secret {
            tree.layout(w, h, scale, &env).map_err(|_| ())?;
            return tree
                .paint(&mut canvas, text, &env, true, |_, _, _| {})
                .map_err(|_| ());
        }
        self.buttons.update(w, h, scale).map_err(|_| ())?;
        let save = self.buttons.id(10).ok_or(())?;
        let cancel = self.buttons.id(20).ok_or(())?;
        let t = self.buttons.tree();
        let a = t.bounds(save).ok_or(())?;
        let b = t.bounds(cancel).ok_or(())?;
        if env.locale.tag() == "nl-NL" {
            let snapshot = self.publisher.publish(t).map_err(|_| ())?;
            for (id, label) in [(save, "Opslaan"), (cancel, "Annuleren")] {
                let node = snapshot.nodes.iter().find(|n| n.id == id).ok_or(())?;
                if node.label != label || node.focused != (id == save) || a.x >= b.x {
                    return Err(());
                }
            }
        } else if env.locale.rtl() {
            let snapshot = self.publisher.publish(t).map_err(|_| ())?;
            if b.x + b.w as i32 > a.x {
                return Err(());
            }
            for (id, label, rect) in [(save, "حفظ التغييرات", a), (cancel, "إلغاء", b)]
            {
                let node = snapshot.nodes.iter().find(|n| n.id == id).ok_or(())?;
                let bounds = node.bounds.ok_or(())?;
                if (bounds.x as i32, bounds.y as i32, bounds.w, bounds.h)
                    != (rect.x, rect.y, rect.w, rect.h)
                    || node.role != Role::Button
                    || node.label != label
                    || node.focused != (id == save)
                    || snapshot.request(id, PRESS).is_err()
                    || t.hit(rect.x, rect.y) != Some(id)
                {
                    return Err(());
                }
            }
        } else if a.x >= b.x {
            return Err(());
        }
        self.buttons.paint(&mut canvas, true).map_err(|_| ())
    }
}

#[cfg(test)]
#[test]
fn language_change_preserves_keyboard_action_and_secret_snapshot() {
    for scale in [1, 2] {
        let mut page = Pages::new(1, 1);
        let mut pixels = vec![0; 736 * 488];
        let mut fonts = Text::default();
        for code in [
            None,
            Some(0x2b),
            Some(0x11),
            Some(0x15),
            Some(0x28),
            Some(0x0c),
            Some(0x09),
        ] {
            if let Some(code) = code {
                assert!(page.key(code).unwrap());
            }
            page.render(&mut pixels, 736, 488, scale, &mut fonts)
                .unwrap();
        }
        assert!(!page.key(0x3d).unwrap());
    }
}
