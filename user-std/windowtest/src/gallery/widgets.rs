use sumi_gfx::{Canvas, Color, Format, appearance::Snapshot, text::Text};
use sumi_ui::{Edit, Kind, Node, Tree};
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
            Node::new(5, Kind::Canvas).min(0, 8),
            Node::new(6, Kind::Label).label("Controls"),
            Node::new(7, Kind::Grid(2)).grow(1),
            Node::new(8, Kind::Row).min(0, 32),
            Node::new(9, Kind::Label).label("Tab   Focus      ↑ ↓   Choose      W   Drawing"),
            Node::new(10, Kind::Canvas).min(0, 6),
        ] {
            t.add(3, n).unwrap()
        }
        for n in [
            Node::new(11, Kind::Label).label("Name"),
            Node::new(12, Kind::Label).label("Password"),
            Node::new(13, Kind::Field).label("Name"),
            Node::new(14, Kind::Secret).label("Password"),
            Node::new(15, Kind::Label).label("Documents"),
            Node::new(16, Kind::Label).label("Actions"),
            Node::new(17, Kind::List).grow(1),
            Node::new(18, Kind::Menu).grow(1),
        ] {
            t.add(7, n).unwrap()
        }
        t.items(17, &[(1, "Draft"), (2, "Notes"), (3, "Schedule")])
            .unwrap();
        t.items(18, &[(1, "Open"), (2, "Save"), (3, "Close")])
            .unwrap();
        for (id, label) in [(19, "Open"), (20, "Save"), (21, "Cancel")] {
            t.add(8, Node::new(id, Kind::Button).min(58, 26).label(label))
                .unwrap()
        }
        t.enable(20, false).unwrap();
        for (id, value) in [(13, "Sumi"), (14, "private")] {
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
        self.tree
            .layout(w / u32::from(scale), h / u32::from(scale), scale, s)
            .map_err(|_| ())?;
        self.tree
            .paint(&mut c, text, s, true, |_, _, _| {})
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
            c.render(&mut vec![0; 736 * 488], 736, 488, scale, &s, &mut text)
                .unwrap();
            assert!(c.tree.bounds(19).unwrap().w > 0);
        }
        c.key(0x51);
        assert_eq!(c.tree.chosen(17), Some(2));
        c.key(0x2b);
        c.key(0x2b);
        c.key(0x2b);
        assert_eq!(c.tree.focused(), Some(21));
    }
}
