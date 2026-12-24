//! Publication is explicit and occurs after layout. Invocations are checked
//! against both the last publication and the tree as it exists on delivery.
//!
//! Of a private part and a password field nothing is collected beyond what
//! `sumi_exchange::semantics` lets them say. It checks that once more.
use super::{Id, Kind, Status, Tree, layout::clip};
use std::collections::BTreeMap;
pub use sumi_exchange::semantics::{
    ArgumentKind, Assembler, Bounds, COMMANDS, CommandNote, Effect, FOCUS, Item, NODES, Node, PART,
    PARTS, PRESS, Position, Request, Role, SELECT, SUBJECT, Snapshot, Subject, Surface, Synthetic,
    TOTAL, Thing, quoted, state, text,
};
use sumi_exchange::{Error, Result};

/// One part of what an app draws itself, such as a bar of a chart.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Drawn {
    /// Means something only to the app. It should stay the same as long as the part does.
    pub key: Id,
    pub label: String,
    pub value: Option<String>,
    pub selected: bool,
    /// What it stands for, if that has a kind and a name.
    pub thing: Option<Thing>,
}
/// What an app says of an element, beside what the element knows itself.
#[derive(Default, PartialEq)]
pub struct About {
    /// One short sentence, at most 256 bytes.
    pub description: String,
    pub thing: Option<Thing>,
    pub required: bool,
    pub busy: bool,
    pub read_only: bool,
    /// This button is a tab, and whether its page is the one that is shown.
    pub tab: Option<bool>,
    /// What a drawing shows.
    pub parts: Vec<Drawn>,
}
/// How many parts of one drawing are given, so that it leaves room for the rest of the window.
const DRAWN: usize = 256;
/// The numbers of the elements in the descriptions of one window. The ids would not do: they count
/// up over all elements, so they would tell how much there is in a private part.
///
/// Only what is told has a number. It keeps it as long as each description lists it, and no number
/// is given twice. The root always has 1. A private part is numbered by its place among those of
/// its parent, so not even that shows whether it is still the same one.
pub struct Names {
    /// The last one that was given.
    last: u32,
    /// What the last description listed.
    told: BTreeMap<Id, u64>,
}
impl Default for Names {
    fn default() -> Self {
        Self {
            last: 1,
            told: BTreeMap::new(),
        }
    }
}
impl Names {
    /// The element that has this number in the last description. A private part, a row and a part
    /// of a drawing are none, as nothing can be done with them.
    pub fn element(&self, number: u64) -> Option<Id> {
        let mut told = self.told.iter();
        told.find_map(|(&id, &n)| (n == number).then_some(id))
    }
}
/// What is in node `of` without being an element with a number.
fn within(of: u64, at: usize) -> u64 {
    of << 32 | (at as u64 + 1)
}
pub struct Publisher {
    names: Names,
    surface: Surface,
    last: Option<Snapshot>,
}
impl Publisher {
    pub fn new(surface: Surface) -> Self {
        Self {
            names: Names::default(),
            surface,
            last: None,
        }
    }
    pub fn publish(&mut self, tree: &Tree) -> Result<&Snapshot> {
        let mut next = tree.describe(&mut self.names, self.surface, |_| About::default())?;
        if let Some(old) = &self.last {
            next.revision = old.revision;
            if next != *old {
                next.revision = old.revision.checked_add(1).ok_or(Error::Stale)?
            }
        }
        self.last = Some(next);
        Ok(self.last.as_ref().unwrap())
    }
    /// Give the focus, or return the element that is to be pressed, for the application's ordinary
    /// command path. It cannot serve as physical input or a fresh consent gesture.
    pub fn receive(&mut self, tree: &mut Tree, action: Synthetic) -> Result<Option<Id>> {
        let last = self.last.as_ref().ok_or(Error::Stale)?;
        if !action.caller.valid() || action.caller.session != self.surface.session {
            return Err(Error::Denied);
        }
        last.validate(action.request)?;
        let current = tree.describe(&mut self.names, self.surface, |_| About::default())?;
        if current.nodes != last.nodes {
            return Err(Error::Stale);
        }
        let id = self.names.element(action.request.node);
        let id = id.ok_or(Error::Stale)?;
        match action.request.action {
            FOCUS => {
                tree.focus(id).map_err(|_| Error::Stale)?;
                Ok(None)
            }
            PRESS => Ok(Some(id)),
            _ => Err(Error::Invalid),
        }
    }
}
/// Every kind says here what it is, so none can be added without.
fn role(kind: Kind) -> Role {
    match kind {
        Kind::MenuBar | Kind::Row | Kind::Column | Kind::Grid(_) => Role::Group,
        Kind::Split(_) => Role::Split,
        Kind::Scroll => Role::Scroll,
        Kind::Dialog => Role::Dialog,
        Kind::Label | Kind::Status(_) => Role::Text,
        Kind::Button | Kind::MenuItem => Role::Button,
        Kind::Checkbox => Role::Checkbox,
        Kind::Radio => Role::Choice,
        Kind::Progress => Role::Progress,
        Kind::Field => Role::Field,
        Kind::Secret => Role::Secret,
        Kind::List => Role::List,
        Kind::Menu => Role::Menu,
        Kind::Canvas => Role::Canvas,
    }
}
/// The states that an app can give to an element. The others would say something wrong, such as a
/// text that is required, and are left out.
fn given_states(kind: Kind) -> u16 {
    match kind {
        Kind::Secret => state::REQUIRED,
        Kind::Field | Kind::Canvas => state::REQUIRED | state::READ_ONLY | state::BUSY,
        Kind::Checkbox | Kind::Radio | Kind::List => state::REQUIRED | state::BUSY,
        Kind::MenuBar
        | Kind::MenuItem
        | Kind::Progress
        | Kind::Status(_)
        | Kind::Row
        | Kind::Column
        | Kind::Grid(_)
        | Kind::Split(_)
        | Kind::Scroll
        | Kind::Dialog
        | Kind::Label
        | Kind::Button
        | Kind::Menu => state::BUSY,
    }
}
/// These bits if it is so.
fn when(yes: bool, bits: u16) -> u16 {
    if yes { bits } else { 0 }
}
fn bounds(r: sumi_gfx::Rect) -> Option<Bounds> {
    (r.w > 0 && r.h > 0).then_some(Bounds {
        x: r.x as u32,
        y: r.y as u32,
        w: r.w,
        h: r.h,
    })
}
/// The nodes of a window, each element before what is in it.
struct Collector<'a, F> {
    tree: &'a Tree,
    about: F,
    names: &'a mut Names,
    /// The numbers of the description before.
    before: BTreeMap<Id, u64>,
    nodes: Vec<Node>,
    /// Less is given than there is, and the nodes do not show it.
    cut: bool,
}
impl<F: Fn(Id) -> About> Collector<'_, F> {
    /// The number of an element that is told. After four billion of them there is none left, and
    /// the window has no description any more. It works as ever.
    fn number(&mut self, id: Id) -> Result<u64> {
        let number = match self.before.get(&id) {
            _ if id == self.tree.root => 1,
            Some(&number) => number,
            None => {
                self.names.last = self.names.last.checked_add(1).ok_or(Error::TooLarge)?;
                self.names.last.into()
            }
        };
        self.names.told.insert(id, number);
        Ok(number)
    }
    fn window(&mut self) -> Result<()> {
        let root = &self.tree.nodes[&self.tree.root];
        if root.visible && root.private {
            self.nodes.push(Node::private(1, None, role(root.kind)))
        } else if root.visible {
            self.element(root.id, None)?
        }
        Ok(())
    }
    /// Of a private part nobody looks further, so nothing of it can get into the description.
    fn children(&mut self, of: &super::Node, number: u64) -> Result<()> {
        let mut private = 0;
        for id in &of.children {
            let child = &self.tree.nodes[id];
            if child.visible && child.private {
                let id = within(number, private);
                private += 1;
                self.nodes
                    .push(Node::private(id, Some(number), role(child.kind)))
            } else if child.visible {
                self.element(*id, Some(number))?
            }
        }
        Ok(())
    }
    /// One that is on, and not private.
    fn element(&mut self, id: Id, parent: Option<u64>) -> Result<()> {
        let tree = self.tree;
        let n = &tree.nodes[&id];
        let role = role(n.kind);
        let about = (self.about)(id);
        // An app often keeps an empty text for a message that may come.
        if matches!(n.kind, Kind::Label | Kind::Status(_))
            && n.label.is_empty()
            && about == About::default()
        {
            return Ok(());
        }
        // Nobody can operate a group. What is in it says itself if it is disabled.
        let enabled = role == Role::Group || tree.active(id);
        let states = when(about.required, state::REQUIRED)
            | when(about.busy, state::BUSY)
            | when(about.read_only, state::READ_ONLY);
        // No more than a password field may say.
        let mut node = Node {
            bounds: bounds(n.clip),
            label: n.label.to_string(),
            states: states & given_states(n.kind),
            enabled,
            focused: tree.focus == Some(id),
            actions: match role {
                _ if !enabled => 0,
                Role::Canvas if n.label.is_empty() => 0,
                // Without anything to scroll or to divide they do not take the focus.
                Role::Scroll | Role::Split if !n.has_bar() => 0,
                _ => role.actions(),
            },
            ..Node::new(self.number(id)?, parent, role)
        };
        let mut inside = Vec::new();
        match n.kind {
            Kind::Secret => {
                self.nodes.push(node);
                return Ok(());
            }
            Kind::Label | Kind::Status(_) => {
                let (label, more) = shown(&node, &n.label);
                node.label = label.unwrap_or_default();
                node.more = more;
                // On screen this is a colour.
                if let Kind::Status(status) = n.kind {
                    let word = match status {
                        Status::Ok => "ok",
                        Status::Warn => "warning",
                        Status::Error => "error",
                    };
                    node.value = Some(word.into())
                }
            }
            Kind::Field => {
                (node.value, node.more) = shown(&node, tree.value(id).unwrap_or_default())
            }
            Kind::Progress => node.value = Some(format!("{}%", n.progress)),
            Kind::Checkbox | Kind::Radio => node.states |= when(n.checked, state::CHECKED),
            Kind::Button | Kind::MenuItem => {
                if let Some(selected) = about.tab {
                    node.role = Role::Tab;
                    node.states |= when(selected, state::SELECTED)
                } else {
                    node.states |= when(n.latched, state::CHECKED)
                }
            }
            Kind::List | Kind::Menu => {
                node.rows = Some(n.rows.len() as u64);
                inside = rows(n, &node)
            }
            Kind::Canvas => {
                self.cut |= about.parts.len() > DRAWN;
                inside = parts(about.parts, &node)
            }
            Kind::Scroll => {
                node.position = Some(Position {
                    at: u64::from(n.scroll.min(n.overflow)) + 1,
                    of: u64::from(n.overflow) + 1,
                })
            }
            Kind::MenuBar
            | Kind::Row
            | Kind::Column
            | Kind::Grid(_)
            | Kind::Split(_)
            | Kind::Dialog => {}
        }
        node.description = about.description;
        node.thing = about.thing;
        let number = node.id;
        self.nodes.push(node);
        self.nodes.append(&mut inside);
        self.children(n, number)
    }
}
/// A text of `n`, and how many bytes of it are not given. What is not on screen is only counted.
/// That is for texts: a name is given all the same.
fn shown(n: &Node, text: &str) -> (Option<String>, u64) {
    match n.bounds {
        Some(_) => (Some(text.to_owned()), 0),
        None => (None, text.len() as u64),
    }
}
/// The rows that are on screen. That there are others follows from the number of rows.
fn rows(n: &super::Node, list: &Node) -> Vec<Node> {
    let all = n.rows_in_place().map(|(at, (key, label), place)| Node {
        bounds: bounds(clip(n.clip, place)),
        label: label.to_string(),
        states: when(n.is_selected(*key), state::SELECTED),
        position: Some(Position {
            at: at as u64 + 1,
            of: n.rows.len() as u64,
        }),
        key: Some(*key),
        ..part(list, at)
    });
    all.filter(|row| row.bounds.is_some()).collect()
}
fn parts(drawn: Vec<Drawn>, drawing: &Node) -> Vec<Node> {
    let all = drawn.into_iter().take(DRAWN).enumerate().map(|(at, p)| {
        let (value, more) = p.value.map_or((None, 0), |value| shown(drawing, &value));
        Node {
            // Where in the drawing it is, only the app knows.
            bounds: drawing.bounds,
            label: p.label,
            value,
            more,
            states: when(p.selected, state::SELECTED),
            key: Some(p.key),
            thing: p.thing,
            ..part(drawing, at)
        }
    });
    all.collect()
}
/// A row of a list or a part of a drawing. It is no element, so nothing can be done with it.
fn part(of: &Node, at: usize) -> Node {
    Node {
        enabled: of.enabled,
        ..Node::new(within(of.id, at), Some(of.id), Role::Item)
    }
}
impl Tree {
    /// What this window says of itself now, after a layout. `names` belongs to this window alone.
    /// `about` gives what the app adds to an element. It is not called for a private part or what
    /// is in one, and of a password field it can only say that it is required.
    ///
    /// What is out of sight comes after what is on screen, and its texts are only counted.
    pub fn describe(
        &self,
        names: &mut Names,
        surface: Surface,
        about: impl Fn(Id) -> About,
    ) -> Result<Snapshot> {
        if self.needs_layout {
            return Err(Error::Stale);
        }
        let (nodes, cut) = self.nodes(names, about)?;
        let mut snapshot = Snapshot {
            nodes,
            ..Snapshot::new(surface, 1)
        };
        snapshot.fit();
        snapshot.cut_short |= cut;
        snapshot.check()?;
        Ok(snapshot)
    }
    /// Also whether less is given than there is.
    fn nodes(&self, names: &mut Names, about: impl Fn(Id) -> About) -> Result<(Vec<Node>, bool)> {
        let mut all = Collector {
            tree: self,
            about,
            before: std::mem::take(&mut names.told),
            names,
            nodes: Vec::new(),
            cut: false,
        };
        all.window()?;
        Ok((all.nodes, all.cut))
    }
}
impl Tree {
    /// An application may give a custom canvas an accessible name and
    /// implement its press handler, or leave it unnamed and passive.
    pub fn set_label(&mut self, id: Id, label: &str) -> Result<()> {
        if label.len() > 1024 || label.chars().any(char::is_control) {
            return Err(Error::Invalid);
        }
        let n = self.nodes.get_mut(&id).ok_or(Error::Stale)?;
        if *n.label != *label {
            n.label = label.into();
            self.invalidate(id)
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Node as Widget;
    use sumi_exchange::Peer;
    use sumi_gfx::appearance::Appearance;
    fn setup() -> (Tree, Publisher) {
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        tree.add(1, Widget::new(2, Kind::Secret).label("Password"))
            .unwrap();
        tree.add(1, Widget::new(3, Kind::Button).label("Save"))
            .unwrap();
        tree.add(1, Widget::new(4, Kind::Button).label("Private"))
            .unwrap();
        tree.show(4, false).unwrap();
        tree.layout(200, 150, 1, &Appearance::new(1).snapshot())
            .unwrap();
        (
            tree,
            Publisher::new(Surface {
                session: 1,
                generation: 2,
                window: 3,
            }),
        )
    }
    #[test]
    fn protected_edits_do_not_even_change_revision() {
        let (mut t, mut p) = setup();
        t.focus(2).unwrap();
        let first = p.publish(&t).unwrap().parts().unwrap();
        t.edit(crate::Edit::Insert("never publish")).unwrap();
        let after = p.publish(&t).unwrap();
        assert_eq!(after.nodes.len(), 3);
        assert_eq!(after.parts().unwrap(), first);
        assert_eq!(after.nodes[1].value, None);
        assert_eq!(after.nodes[1].role, Role::Secret);
    }
    #[test]
    fn rtl_secret_focus_exposes_only_the_translated_label_during_composition() {
        use crate::Edit;

        let (mut tree, mut publisher) = setup();
        let mut appearance = Appearance::new(1);
        appearance.update(1, 2, "locale=ar-EG").unwrap();
        let env = appearance.snapshot();
        let label = env
            .locale
            .text("password", &[("ar", "password", "كلمة المرور")]);
        tree.set_label(2, label).unwrap();
        tree.layout(200, 150, 2, &env).unwrap();
        let snapshot = publisher.publish(&tree).unwrap();
        assert!(snapshot.request(2, PRESS).is_err());
        let focus = Synthetic {
            caller: Peer {
                session: 1,
                uid: 0,
                app: 2,
                pid: 3,
            },
            request: snapshot.request(2, FOCUS).unwrap(),
        };
        assert_eq!(publisher.receive(&mut tree, focus), Ok(None));
        let focused = publisher.publish(&tree).unwrap();
        let field = focused.nodes.iter().find(|n| n.id == 2).unwrap();
        assert!(field.focused);
        assert_eq!(field.label, "كلمة المرور");
        assert_eq!(field.role, Role::Secret);
        assert_eq!(field.value, None);
        let before = focused.parts().unwrap();
        for edit in [Edit::Preedit("س"), Edit::Insert("سر خاص"), Edit::SelectAll] {
            tree.edit(edit).unwrap();
            assert_eq!(publisher.publish(&tree).unwrap().parts().unwrap(), before);
        }
        assert_eq!(tree.selection(2), None);
        assert_eq!(tree.take_secret(2).unwrap(), "سر خاص");
    }
    #[test]
    fn five_thousand_elements_are_described_and_cut() {
        let (_, mut publisher) = setup();
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        for id in 2..5_002 {
            let label = format!("Order {id}");
            tree.add(1, Widget::new(id, Kind::Button).label(&label))
                .unwrap();
        }
        let env = Appearance::new(1).snapshot();
        tree.layout(300, 16_000, 1, &env).unwrap();
        // What is on screen comes first, and then as much of the rest as fits.
        let some = publisher.publish(&tree).unwrap();
        assert!(some.cut_short);
        assert_eq!(some.nodes.len(), NODES);
        let on_screen = some.nodes.iter().filter(|n| n.bounds.is_some()).count();
        assert!(on_screen > 256 && on_screen < NODES);
        assert!(some.nodes[..on_screen].iter().all(|n| n.bounds.is_some()));
        // In a wide window with 70 columns all of them are on screen.
        let mut tree = Tree::new(1, Kind::Grid(70)).unwrap();
        for id in 2..5_002 {
            let label = format!("Order {id}");
            tree.add(1, Widget::new(id, Kind::Button).label(&label))
                .unwrap();
        }
        tree.layout(16_000, 16_000, 1, &env).unwrap();
        let all = publisher.publish(&tree).unwrap();
        assert!(all.cut_short);
        assert_eq!(all.nodes.len(), NODES);
        let mut assembler = Assembler::new(all.surface);
        let parts = all.parts().unwrap();
        let mut read = None;
        for part in &parts {
            read = assembler.push(part).unwrap();
        }
        assert!(parts.len() > 1);
        assert_eq!(read.as_ref(), Some(all));
        // What was given can still be used.
        assert!(all.request(4_000, PRESS).is_ok());
    }
    #[test]
    fn the_deepest_window_is_described_whole() {
        let (_, mut publisher) = setup();
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        for id in 2..=64 {
            tree.add(id - 1, Widget::new(id, Kind::Column).grow(1).min(20, 20))
                .unwrap()
        }
        // The tree itself refuses the next level, so nothing deeper can come from a window.
        assert!(tree.add(64, Widget::new(65, Kind::Label)).is_err());
        tree.layout(300, 160, 1, &Appearance::new(1).snapshot())
            .unwrap();
        let snapshot = publisher.publish(&tree).unwrap();
        assert_eq!(snapshot.nodes.len(), 64);
        assert!(!snapshot.cut_short);
    }
    #[test]
    fn a_scroll_area_says_how_far_down_it_is() {
        let (_, mut publisher) = setup();
        let env = Appearance::new(1).snapshot();
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        tree.add(1, Widget::new(2, Kind::Scroll).label("Orders").grow(1))
            .unwrap();
        tree.add(2, Widget::new(3, Kind::Label).label("short"))
            .unwrap();
        tree.layout(300, 160, 1, &env).unwrap();
        let area = &publisher.publish(&tree).unwrap().nodes[1];
        assert_eq!(area.role, Role::Scroll);
        assert_eq!(area.position, Some(Position { at: 1, of: 1 }));
        assert_eq!(area.actions, 0);
        tree.add(2, Widget::new(4, Kind::Canvas).min(20, 1_000))
            .unwrap();
        tree.layout(300, 160, 1, &env).unwrap();
        tree.focus(2).unwrap();
        let mut at = |tree: &Tree| {
            let area = &publisher.publish(tree).unwrap().nodes[1];
            assert!(area.focused);
            assert_eq!(area.actions, FOCUS);
            area.position.unwrap()
        };
        let top = at(&tree);
        assert!(top.at == 1 && top.of > 800);
        assert!(tree.step(crate::Step::Lines(1)));
        tree.layout(300, 160, 1, &env).unwrap();
        let next = at(&tree);
        assert!(next.at > 1 && next.at < next.of);
        assert!(tree.step(crate::Step::End));
        tree.layout(300, 160, 1, &env).unwrap();
        let end = at(&tree);
        assert_eq!((end.at, end.of), (top.of, top.of));
    }
    const SURFACE: Surface = Surface {
        session: 1,
        generation: 2,
        window: 3,
    };
    fn tree(size: (u32, u32), nodes: impl IntoIterator<Item = (Id, Widget)>) -> Tree {
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        for (parent, n) in nodes {
            tree.add(parent, n).unwrap()
        }
        lay_out(&mut tree, size);
        tree
    }
    fn lay_out(tree: &mut Tree, (w, h): (u32, u32)) {
        tree.layout(w, h, 1, &Appearance::new(1).snapshot())
            .unwrap()
    }
    fn described(tree: &Tree) -> Snapshot {
        tree.describe(&mut Names::default(), SURFACE, |_| About::default())
            .unwrap()
    }
    fn contents(s: &Snapshot) -> String {
        s.check().unwrap();
        text("A", "W", s).contents
    }
    fn node(s: &Snapshot, id: Id) -> &Node {
        s.nodes.iter().find(|n| n.id == id).unwrap()
    }
    /// Before `fit`, which would take away what must not be there in the first place.
    #[test]
    fn hidden_content_is_not_even_collected() {
        let mut t = tree(
            (300, 300),
            [
                (1, Widget::new(2, Kind::Secret).label("Password")),
                (
                    1,
                    Widget::new(3, Kind::Column).label("Margins").private(true),
                ),
                (3, Widget::new(4, Kind::Field).label("Margin")),
                (3, Widget::new(5, Kind::Secret).label("Key")),
                (3, Widget::new(6, Kind::List).private(true)),
                (1, Widget::new(7, Kind::List).label("Prices").private(true)),
                (1, Widget::new(8, Kind::Canvas).label("Sums").private(true)),
                (1, Widget::new(9, Kind::Secret).private(true).label("Pin")),
            ],
        );
        t.items(7, &[(1, "41 percent")]).unwrap();
        t.set_value(4, "41").unwrap();
        t.focus(2).unwrap();
        t.edit(crate::Edit::Insert("tulip")).unwrap();
        lay_out(&mut t, (300, 300));
        // The app is not asked for a private part, and for a password only this counts.
        let about = |id| {
            assert!([1, 2].contains(&id), "{id}");
            About {
                description: "five letters".into(),
                thing: Some(Thing::default()),
                required: id == 2,
                busy: true,
                read_only: true,
                tab: Some(true),
                parts: vec![Drawn::default()],
            }
        };
        let mut names = Names::default();
        let (nodes, cut) = t.nodes(&mut names, about).unwrap();
        assert!(!cut);
        let r = t.bounds(2).unwrap();
        let password = Node {
            bounds: Some(Bounds {
                x: r.x as u32,
                y: r.y as u32,
                w: r.w,
                h: r.h,
            }),
            label: "Password".into(),
            states: state::REQUIRED,
            focused: true,
            actions: FOCUS,
            ..Node::new(2, Some(1), Role::Secret)
        };
        let private = |nth: u64, role| Node::private(1 << 32 | nth, Some(1), role);
        assert_eq!(
            nodes[1..],
            [
                password,
                private(1, Role::Group),
                private(2, Role::List),
                private(3, Role::Canvas),
                private(4, Role::Secret),
            ]
        );
        assert_eq!(names.told, BTreeMap::from([(1, 1), (2, 2)]));
        assert_eq!(names.last, 2);
    }
    #[test]
    fn what_is_in_a_private_part_changes_nothing() {
        let window = |inside: Vec<Widget>| {
            let mut all = vec![
                (1, Widget::new(2, Kind::Button).label("Save")),
                (1, Widget::new(3, Kind::Scroll).private(true).min(0, 60)),
                (1, Widget::new(4, Kind::Button).label("Print")),
            ];
            all.extend(inside.into_iter().map(|n| (3, n)));
            tree((300, 200), all)
        };
        let empty = described(&window(vec![]));
        let mut full = window(vec![
            Widget::new(10, Kind::Button).label("One"),
            Widget::new(11, Kind::Canvas).min(200, 5_000),
        ]);
        full.focus(10).unwrap();
        assert_eq!(described(&full), empty);
        assert_eq!(
            contents(&empty),
            "contents:\n  button \"Save\"\n  (private part)\n  button \"Print\"\n"
        );
        // More in it than a description can hold.
        let many = (10..5_010).map(|id| Widget::new(id, Kind::Label).label("x"));
        assert_eq!(described(&window(many.collect())), empty);
    }
    #[test]
    fn a_group_is_never_disabled() {
        let mut t = tree(
            (300, 300),
            [
                (1, Widget::new(2, Kind::Row)),
                (2, Widget::new(3, Kind::Label).label("Name")),
                (2, Widget::new(4, Kind::Button).label("Save")),
                (1, Widget::new(5, Kind::Dialog)),
                (5, Widget::new(6, Kind::Row)),
                (6, Widget::new(7, Kind::Button).label("Yes")),
            ],
        );
        t.modal(Some(5)).unwrap();
        assert_eq!(
            contents(&described(&t)),
            "contents:\n  text \"Name\", disabled\n  button \"Save\", disabled\n  \
             dialog\n    button \"Yes\"\n"
        );
        t.modal(None).unwrap();
        t.enable(2, false).unwrap();
        let s = described(&t);
        assert!(node(&s, 2).enabled && !node(&s, 4).enabled);
    }
    #[test]
    fn what_is_scrolled_out_of_sight_is_named_and_its_text_counted() {
        let mut t = tree(
            (300, 100),
            [
                (1, Widget::new(2, Kind::Scroll).grow(1)),
                (2, Widget::new(3, Kind::Label).label("Orders")),
                (2, Widget::new(4, Kind::Canvas).min(10, 1_000)),
                (2, Widget::new(5, Kind::Label).label("Total")),
                (2, Widget::new(6, Kind::Field).label("Name")),
                (2, Widget::new(7, Kind::Field).label("Town")),
                (
                    2,
                    Widget::new(8, Kind::Checkbox).label("Paid").checked(true),
                ),
                (2, Widget::new(9, Kind::List).label("Lines")),
                (2, Widget::new(10, Kind::Secret).label("Password")),
                (2, Widget::new(11, Kind::Button).label("Hidden by the app")),
            ],
        );
        t.set_value(6, "North Paper").unwrap();
        t.items(9, &[(1, "Ink"), (2, "Paper")]).unwrap();
        t.show(11, false).unwrap();
        lay_out(&mut t, (300, 100));
        let s = described(&t);
        assert_eq!(node(&s, 3).label, "Orders");
        assert_eq!(node(&s, 2).position.unwrap().at, 1);
        for id in 5..=11 {
            let found = s.nodes.iter().find(|n| n.id == id);
            assert_eq!(found.is_some(), id != 11);
            assert!(found.is_none_or(|n| n.bounds.is_none()), "{id}");
        }
        let of = |id| {
            let n = node(&s, id);
            (n.label.as_str(), n.value.as_deref(), n.more, n.rows)
        };
        assert_eq!(of(5), ("", None, 5, None));
        assert_eq!(of(6), ("Name", None, 11, None));
        assert_eq!(of(7), ("Town", None, 0, None));
        assert_eq!(of(8), ("Paid", None, 0, None));
        assert_eq!(node(&s, 8).states, state::CHECKED);
        assert_eq!(of(9), ("Lines", None, 0, Some(2)));
        assert_eq!(of(10), ("Password", None, 0, None));
        assert!(s.cut_short);
        assert!(s.nodes.iter().all(|n| n.role != Role::Item));
        // On screen the text is there.
        t.scroll(2, 5_000).unwrap();
        lay_out(&mut t, (300, 1_000));
        let s = described(&t);
        assert_eq!(node(&s, 6).value.as_deref(), Some("North Paper"));
        assert_eq!(node(&s, 6).more, 0);
    }
    #[test]
    fn a_selection_out_of_sight_stays_the_subject() {
        let t = tree(
            (300, 100),
            [
                (1, Widget::new(2, Kind::Scroll).grow(1)),
                (2, Widget::new(3, Kind::Canvas).min(10, 1_000)),
                (2, Widget::new(4, Kind::Field)),
            ],
        );
        let mut s = described(&t);
        assert_eq!(node(&s, 4).bounds, None);
        let subject = Subject::Text {
            node: 4,
            text: "two".into(),
            total: 3,
        };
        s.subject = subject.clone();
        s.fit();
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.subject, subject);
    }
    #[test]
    fn the_rows_in_view_are_described() {
        let mut t = tree(
            (300, 100),
            [(1, Widget::new(2, Kind::List).label("Orders").grow(1))],
        );
        assert_eq!(node(&described(&t), 2).rows, Some(0));
        let rows: Vec<_> = (0..500)
            .map(|i| (1_000 + i, format!("Order {i}")))
            .collect();
        let rows: Vec<_> = rows.iter().map(|(id, s)| (*id, s.as_str())).collect();
        t.items(2, &rows).unwrap();
        t.highlight(2, &[1_003, 1_005, 1_400]).unwrap();
        lay_out(&mut t, (300, 100));
        assert!(t.wheel(10, 10, 2));
        let s = described(&t);
        assert!(!s.cut_short);
        let shown: Vec<_> = s.nodes.iter().filter(|n| n.role == Role::Item).collect();
        assert!(shown.len() > 2 && shown.len() < 10);
        for (i, n) in shown.iter().enumerate() {
            let at = i as u64 + 2;
            assert_eq!(n.id, 2 << 32 | (at + 1));
            assert_eq!((n.parent, n.key), (Some(2), Some(1_000 + at)));
            assert_eq!(n.label, format!("Order {at}"));
            assert_eq!(
                n.position,
                Some(Position {
                    at: at + 1,
                    of: 500
                })
            );
            assert_eq!(n.states & state::SELECTED != 0, at == 3 || at == 5);
            assert_eq!(n.actions, 0);
        }
        // Each row is where it is drawn, and the last is cut off at the end of the list.
        let list = node(&s, 2).bounds.unwrap();
        let (first, last) = (
            shown[0].bounds.unwrap(),
            shown.last().unwrap().bounds.unwrap(),
        );
        assert_eq!((first.y, last.y + last.h), (list.y, list.y + list.h));
        assert_eq!(t.row_at(2, last.y as i32), shown.last().unwrap().key);
        assert_eq!(s.request(shown[0].id, SELECT), Err(Error::Denied));
    }
    #[test]
    fn a_number_never_names_two_nodes() {
        // The ids of the elements may be any.
        let lists = [5 << 32 | 1, 1 << 32, Id::MAX];
        let mut t = tree((300, 300), []);
        for id in lists {
            t.add(1, Widget::new(id, Kind::List)).unwrap();
            t.items(id, &[(1, "a"), (2, "b")]).unwrap();
        }
        for id in [7, 8] {
            t.add(1, Widget::new(id, Kind::List).private(true)).unwrap();
        }
        // The root's id cannot come back in a private part either.
        t.add(1, Widget::new(9, Kind::Column).private(true))
            .unwrap();
        assert!(t.add(9, Widget::new(1, Kind::Label)).is_err());
        lay_out(&mut t, (300, 300));
        let s = described(&t);
        let numbers: std::collections::BTreeSet<_> = s.nodes.iter().map(|n| n.id).collect();
        assert_eq!((numbers.len(), s.nodes.len()), (13, 13));
        assert!(!s.cut_short);
    }
    #[test]
    fn a_number_stays_with_its_element_and_is_never_given_again() {
        let mut names = Names::default();
        let mut t = tree(
            (300, 300),
            [
                (1, Widget::new(20, Kind::Button).label("Save")),
                (1, Widget::new(30, Kind::Button).label("Print")),
                (1, Widget::new(40, Kind::Row).private(true)),
                (40, Widget::new(50, Kind::Button)),
            ],
        );
        let mut numbers = |t: &mut Tree| {
            lay_out(t, (300, 300));
            let s = t.describe(&mut names, SURFACE, |_| About::default());
            let numbers: Vec<_> = s.unwrap().nodes.iter().map(|n| n.id).collect();
            let elements = numbers
                .iter()
                .map(|n| names.element(*n))
                .collect::<Vec<_>>();
            (numbers, elements)
        };
        let private = 1 << 32 | 1;
        assert_eq!(
            numbers(&mut t),
            (
                vec![1, 2, 3, private],
                vec![Some(1), Some(20), Some(30), None]
            )
        );
        t.show(20, false).unwrap();
        assert_eq!(numbers(&mut t).0, [1, 3, private]);
        t.show(20, true).unwrap();
        t.add(1, Widget::new(60, Kind::Button)).unwrap();
        assert_eq!(
            numbers(&mut t),
            (
                vec![1, 4, 3, private, 5],
                vec![Some(1), Some(20), Some(30), None, Some(60)]
            )
        );
        assert_eq!(names.element(2), None);
        // Without a number left there is no description, rather than a wrong one.
        names.last = u32::MAX - 1;
        t.add(1, Widget::new(70, Kind::Button)).unwrap();
        lay_out(&mut t, (300, 300));
        let s = t.describe(&mut names, SURFACE, |_| About::default());
        assert_eq!(s.unwrap().nodes.last().unwrap().id, u32::MAX.into());
        t.add(1, Widget::new(80, Kind::Button)).unwrap();
        lay_out(&mut t, (300, 300));
        for _ in 0..2 {
            let s = t.describe(&mut names, SURFACE, |_| About::default());
            assert_eq!(s, Err(Error::TooLarge));
        }
    }
    /// Today no app can make the root private. If one can some day, nothing gets out.
    #[test]
    fn a_private_root_is_all_there_is() {
        let mut t = tree(
            (300, 100),
            [(1, Widget::new(2, Kind::Button).label("Save"))],
        );
        t.nodes.get_mut(&1).unwrap().private = true;
        let s = described(&t);
        assert_eq!(s.nodes, [Node::private(1, None, Role::Group)]);
    }
    #[test]
    fn a_request_reaches_the_element_behind_the_number() {
        let mut t = tree(
            (300, 100),
            [
                (1, Widget::new(9, Kind::Button).label("Save")),
                (1, Widget::new(2, Kind::Button).label("Delete")),
            ],
        );
        let mut p = Publisher::new(SURFACE);
        let s = p.publish(&t).unwrap();
        let save = node(s, 2);
        assert_eq!(save.label, "Save");
        let call = |action| Synthetic {
            caller: Peer {
                session: 1,
                uid: 0,
                app: 2,
                pid: 3,
            },
            request: s.request(2, action).unwrap(),
        };
        let (press, focus) = (call(PRESS), call(FOCUS));
        assert_eq!(p.receive(&mut t, press), Ok(Some(9)));
        assert_eq!(p.receive(&mut t, focus), Ok(None));
        assert_eq!(t.focused(), Some(9));
    }
    #[test]
    fn a_state_that_an_element_cannot_have_is_not_said() {
        let t = tree(
            (300, 300),
            [
                (1, Widget::new(2, Kind::Label).label("Text")),
                (1, Widget::new(3, Kind::Field).label("Field")),
                (1, Widget::new(4, Kind::Button).label("Button")),
                (1, Widget::new(5, Kind::Checkbox).label("Checkbox")),
            ],
        );
        let about = |_| About {
            required: true,
            busy: true,
            read_only: true,
            parts: vec![Drawn::default()],
            ..About::default()
        };
        assert_eq!(
            contents(&t.describe(&mut Names::default(), SURFACE, about).unwrap()),
            "contents:\n  group, busy\n    text \"Text\", busy\n    \
             field \"Field\", busy, required, read only, empty\n    \
             button \"Button\", busy\n    checkbox \"Checkbox\", off, busy, required\n"
        );
    }
    #[test]
    fn only_a_split_with_a_divider_takes_the_focus() {
        for parts in [1, 2] {
            let mut t = tree((300, 100), [(1, Widget::new(2, Kind::Split(500)))]);
            for i in 0..parts {
                t.add(2, Widget::new(3 + i, Kind::Button).label("Part"))
                    .unwrap();
            }
            lay_out(&mut t, (300, 100));
            let actions = node(&described(&t), 2).actions;
            assert_eq!(actions, if parts == 2 { FOCUS } else { 0 });
            assert_eq!(t.focus(2).is_ok(), parts == 2);
        }
    }
    #[test]
    fn an_empty_text_is_listed_only_if_something_is_said_of_it() {
        let t = tree((300, 100), [(1, Widget::new(2, Kind::Label))]);
        assert_eq!(described(&t).nodes.len(), 1);
        let about = |id| About {
            busy: id == 2,
            ..About::default()
        };
        assert_eq!(
            t.describe(&mut Names::default(), SURFACE, about)
                .unwrap()
                .nodes
                .len(),
            2
        );
    }
    #[test]
    fn stale_synthetic_input_is_not_dispatched() {
        let (mut t, mut p) = setup();
        let request = p.publish(&t).unwrap().request(3, PRESS).unwrap();
        let call = Synthetic {
            caller: Peer {
                session: 1,
                uid: 0,
                app: 2,
                pid: 3,
            },
            request,
        };
        assert_eq!(p.receive(&mut t, call), Ok(Some(3)));
        t.enable(3, false).unwrap();
        assert_eq!(p.receive(&mut t, call), Err(Error::Stale));
        assert_eq!(p.publish(&t).unwrap().revision, 2);
        t.enable(3, true).unwrap();
        assert_eq!(p.publish(&t).unwrap().revision, 3);
        assert_eq!(p.receive(&mut t, call), Err(Error::Stale));
        t.remove(3).unwrap();
        assert!(p.publish(&t).is_err());
    }
}
