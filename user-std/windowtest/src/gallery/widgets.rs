use sumi_gfx::{Canvas, Color, Format, appearance::Snapshot, text::Text};
use sumi_ui::{Edit, Kind, Node, Status, Tree};
pub struct Controls {
    pub visible: bool,
    tree: Tree,
}
impl Controls {
    pub fn new() -> Self {
        let mut t = Tree::new(1, Kind::Row).unwrap();
        for n in [
            Node::new(2, Kind::Canvas).min(14, 0),
            Node::new(3, Kind::Column).grow(1),
            Node::new(4, Kind::Canvas).min(14, 0),
        ] {
            t.add(1, n).unwrap()
        }
        for n in [
            Node::new(5, Kind::MenuBar),
            Node::new(7, Kind::Grid(2)).grow(1),
            Node::new(8, Kind::Row).min(0, 30),
            Node::new(22, Kind::Row),
            Node::new(23, Kind::Row),
            Node::new(9, Kind::Label).label("Tab   Focus      ↑ ↓   Choose      W   Controls"),
        ] {
            t.add(3, n).unwrap()
        }
        for (i, name) in [(30, "File"), (31, "Edit"), (32, "View")] {
            t.add(5, Node::new(i, Kind::MenuItem).label(name)).unwrap();
        }
        for n in [
            Node::new(11, Kind::Label).label("Name"),
            Node::new(12, Kind::Label).label("Password"),
            Node::new(13, Kind::Field).label("Name"),
            Node::new(14, Kind::Secret).label("Password"),
            Node::new(17, Kind::List).grow(1),
            Node::new(18, Kind::Menu).grow(1),
        ] {
            t.add(7, n).unwrap()
        }
        for n in [
            Node::new(24, Kind::Checkbox)
                .label("Keep a backup")
                .checked(true),
            Node::new(25, Kind::Radio).label("Plain text"),
            Node::new(26, Kind::Progress)
                .progress(40)
                .min(72, 14)
                .grow(1),
        ] {
            t.add(22, n).unwrap();
        }
        for (i, status, label) in [
            (27, Status::Ok, "ok"),
            (28, Status::Warn, "warning"),
            (29, Status::Error, "error"),
        ] {
            t.add(23, Node::new(i, Kind::Status(status)).label(label))
                .unwrap();
        }
        t.items(17, &[(1, "Draft"), (2, "Notes"), (3, "Schedule")])
            .unwrap();
        t.items(18, &[(1, "Open"), (2, "Save"), (3, "Close")])
            .unwrap();
        for (id, label) in [(19, "OK"), (20, "Save"), (21, "Cancel"), (33, "Pressed")] {
            t.add(
                8,
                Node::new(id, Kind::Button)
                    .default_button(id == 19)
                    .pressed(id == 33)
                    .min(58, 26)
                    .label(label),
            )
            .unwrap()
        }
        t.enable(20, false).unwrap();
        for (id, value) in [(13, "plan.txt"), (14, "private")] {
            t.focus(id).unwrap();
            t.edit(Edit::Insert(value)).unwrap()
        }
        t.focus(17).unwrap();
        t.choose(false);
        Self {
            visible: false,
            tree: t,
        }
    }
    pub fn key(&mut self, code: u16) -> bool {
        match code {
            0x1a => self.visible = !self.visible,
            0x2b if self.visible => {
                self.tree.traverse(false);
            }
            0x28 | 0x2c if self.visible => {
                if let Some(id) = self.tree.focused() {
                    self.tree.activate(id);
                }
            }
            0x51 | 0x52 if self.visible => {
                self.tree.choose(code == 0x52);
            }
            _ => return false,
        }
        true
    }
    pub fn render(
        &mut self,
        px: &mut [u32],
        w: u32,
        h: u32,
        scale: u8,
        s: &Snapshot,
        text: &mut Text,
    ) -> Result<(), ()> {
        let mut c = Canvas::new(px, w, h, w as usize, scale, Format::Opaque).map_err(|_| ())?;
        c.clear(Color::rgb(s.theme.face));
        self.paint(
            &mut c,
            (w / u32::from(scale), h / u32::from(scale)),
            s,
            text,
        )
    }
    pub fn paint(
        &mut self,
        c: &mut Canvas<'_>,
        (w, h): (u32, u32),
        s: &Snapshot,
        text: &mut Text,
    ) -> Result<(), ()> {
        self.tree.layout(w, h, c.scale(), s).map_err(|_| ())?;
        self.tree
            .paint(c, text, s, self.visible, |_, _, _| {})
            .map_err(|_| ())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controls_switch_focus_and_skip_disabled_save() {
        let mut c = Controls::new();
        assert!(c.key(0x1a));
        assert!(c.visible);
        let mut text = Text::default();
        let s = sumi_gfx::appearance::Appearance::new(1).snapshot();
        for scale in [1, 2] {
            c.render(&mut vec![0; 1104 * 640], 1104, 640, scale, &s, &mut text)
                .unwrap();
            assert!(c.tree.bounds(19).unwrap().w > 0);
            let footer = c.tree.bounds(9).unwrap();
            assert!(footer.y + footer.h as i32 <= 640 / i32::from(scale));
            assert!(footer.h > 12);
            assert!(c.tree.bounds(26).unwrap().w >= 72);
        }
        c.key(0x51);
        assert_eq!(c.tree.chosen(17), Some(2));
        c.key(0x2b);
        c.key(0x2b);
        c.key(0x2b);
        assert_eq!(c.tree.focused(), Some(21));
        c.key(0x2b);
        c.key(0x2b);
        assert_eq!(c.tree.focused(), Some(24));
        c.key(0x2c);
        assert_eq!(c.tree.checked(24), Some(false));
    }
}
