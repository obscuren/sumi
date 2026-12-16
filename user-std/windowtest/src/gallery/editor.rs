//! A small, single-line editor. The broker owns all directory authority.
use sumi_exchange::wire::Message;
use sumi_proto::window::admission::{Evidence, Purpose};
use sumi_ui::{Edit, Kind, Node, Tree, command::*};
use windowtest::document::{Document, ResultCode, Save};
#[cfg(target_os = "sumi")]
#[path = "editor/guest.rs"]
pub mod guest;
const ROOT: u64 = 1;
const FIELD: u64 = 3;
const OPEN: u64 = 5;
const SAVE: u64 = 6;
const STATUS: u64 = 7;
struct Editor {
    tree: Tree,
    model: Model,
    commands: Commands,
    clipboard: Option<String>,
    proposed: Option<(String, bool)>,
}
struct Model {
    document: Document<bool>,
    pending: Option<Save<bool>>,
    generation: u64,
}
impl Handler for Model {
    fn validate(&self, t: Target, c: &Command, _: &Argument) -> State {
        if t != Target::Document(self.generation) {
            return State::Unsupported;
        }
        match c {
            Command::Save if self.document.dirty() && !self.document.saving() => State::Enabled,
            Command::Open if !self.document.dirty() && !self.document.saving() => State::Enabled,
            Command::Save | Command::Open => State::Disabled,
            _ => State::Unsupported,
        }
    }
    fn perform(&mut self, _: Target, c: &Command, _: &Argument) -> Outcome {
        if c == &Command::Save {
            let Ok(s) = self.document.begin(Some(true)) else {
                return Outcome::Failed;
            };
            self.pending = Some(s);
        }
        Outcome::Deferred
    }
}
impl Editor {
    fn new() -> Self {
        let mut tree = Tree::new(8, Kind::Row).unwrap();
        for n in [
            Node::new(9, Kind::Canvas).min(12, 0),
            Node::new(ROOT, Kind::Column).grow(1),
            Node::new(10, Kind::Canvas).min(12, 0),
        ] {
            tree.add(8, n).unwrap()
        }
        tree.add(ROOT, Node::new(11, Kind::Canvas).min(0, 10))
            .unwrap();
        tree.add(ROOT, Node::new(2, Kind::Label).label("Document"))
            .unwrap();
        tree.add(
            ROOT,
            Node::new(FIELD, Kind::Field).label("Text").min(120, 36),
        )
        .unwrap();
        tree.add(ROOT, Node::new(12, Kind::Canvas).min(0, 4))
            .unwrap();
        tree.add(ROOT, Node::new(4, Kind::Row).min(100, 32))
            .unwrap();
        tree.add(4, Node::new(OPEN, Kind::Button).label("Open").min(76, 30))
            .unwrap();
        tree.add(4, Node::new(SAVE, Kind::Button).label("Save").min(76, 30))
            .unwrap();
        tree.add(
            ROOT,
            Node::new(STATUS, Kind::Label).label("Super+O  Open a document"),
        )
        .unwrap();
        tree.focus(FIELD).unwrap();
        tree.enable(SAVE, false).unwrap();
        let mut commands = Commands::default();
        for (c, l, key) in [(Command::Open, "Open", 0x12), (Command::Save, "Save", 0x16)] {
            commands
                .add(Spec::new(c, l, Schema::None).unwrap().shortcut(Shortcut {
                    key,
                    modifiers: sumi_proto::screen::mods::SUPER,
                }))
                .unwrap()
        }
        Self {
            tree,
            model: Model {
                document: Document::open(1, 1, "", false).unwrap(),
                pending: None,
                generation: 1,
            },
            commands,
            clipboard: None,
            proposed: None,
        }
    }
    fn refresh(&mut self) {
        let doc = &self.model.document;
        self.tree
            .enable(OPEN, !doc.dirty() && !doc.saving())
            .unwrap();
        self.tree
            .enable(SAVE, doc.dirty() && !doc.saving())
            .unwrap();
        let status = if doc.saving() {
            "Saving…"
        } else if doc.dirty() {
            "Edited    Super+S  Save"
        } else if *doc.binding() {
            "Saved"
        } else {
            "Super+O  Open a document"
        };
        self.tree.set_label(STATUS, status).unwrap();
    }
    fn open(&mut self, text: &str) -> Option<()> {
        if self.model.document.saving()
            || self.model.document.dirty()
            || text.chars().any(char::is_control)
        {
            return None;
        }
        let g = self.model.generation.checked_add(1)?;
        let doc = Document::open(g, 1, text, false).ok()?;
        self.tree.focus(FIELD).ok()?;
        self.tree.edit(Edit::SelectAll).ok()?;
        self.tree.edit(Edit::Insert(text)).ok()?;
        self.model.document = doc;
        self.model.generation = g;
        self.refresh();
        Some(())
    }
    fn edit(&mut self, e: Edit<'_>) {
        self.cancel_cut();
        if self.tree.edit(e).is_ok() {
            let value = self.tree.value(FIELD).unwrap();
            if value != self.model.document.text() {
                self.model.document.replace(value).unwrap();
                self.refresh()
            }
        }
    }
    fn command(&mut self, key: u16) -> Option<Command> {
        let s = self.commands.lookup(Shortcut {
            key,
            modifiers: sumi_proto::screen::mods::SUPER,
        })?;
        let ctx = Context {
            key: Some(Window {
                tree: &self.tree,
                id: 1,
                document: Some(self.model.generation),
                associated: None,
            }),
        };
        let selected = ctx
            .resolve(s, Origin::Focus, Argument::None, &self.model)
            .ok()?;
        if selected.execute(&ctx, &mut self.model).ok()? != Outcome::Deferred {
            return None;
        }
        let command = s.command().clone();
        self.refresh();
        Some(command)
    }
    fn offered(&mut self, accepted: bool) {
        let Some((text, cut)) = self.proposed.take() else {
            return;
        };
        if !accepted {
            return;
        }
        if cut && self.tree.focused() == Some(FIELD) && self.tree.selection(FIELD) == Some(&text) {
            self.edit(Edit::Delete);
        }
        self.clipboard = Some(text)
    }
    fn cancel_cut(&mut self) {
        if let Some((_, cut)) = &mut self.proposed {
            *cut = false
        }
    }
    fn physical(&mut self, q: Evidence) -> Vec<Message> {
        match q.purpose {
            Purpose::Copy | Purpose::Cut => {
                let Some(text) = self
                    .tree
                    .selection(FIELD)
                    .filter(|_| self.tree.focused() == Some(FIELD))
                else {
                    return vec![];
                };
                if self.proposed.is_some() {
                    return vec![];
                }
                self.proposed = Some((text.to_owned(), q.purpose == Purpose::Cut));
            }
            Purpose::Paste | Purpose::Primary if self.tree.focused() == Some(FIELD) => {}
            Purpose::Open if self.command(0x12).is_some() => {}
            Purpose::SaveAs if self.command(0x16).is_some() => {
                return vec![Message::Input(q), self.save().unwrap()];
            }
            _ => return vec![],
        }
        vec![Message::Input(q)]
    }
    fn save(&self) -> Option<Message> {
        Some(Message::Save(self.model.pending.as_ref()?.text().into()))
    }
    fn complete(&mut self, result: ResultCode) -> Option<()> {
        let s = self.model.pending.take()?;
        self.model.document.finish(s, result).ok()?;
        self.refresh();
        Some(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cut_needs_acceptance_and_an_unchanged_selection() {
        let mut e = Editor::new();
        e.open("draft").unwrap();
        let cut = Evidence {
            purpose: Purpose::Cut,
            epoch: 1,
            serial: 1,
        };
        e.edit(Edit::SelectAll);
        e.physical(cut);
        e.offered(false);
        assert_eq!(e.model.document.text(), "draft");
        e.physical(cut);
        e.edit(Edit::SelectAll);
        e.offered(true);
        assert_eq!(e.model.document.text(), "draft");
        e.physical(cut);
        e.offered(true);
        assert_eq!(e.model.document.text(), "");
    }
    #[test]
    fn keyboard_and_semantic_save_share_validation() {
        let mut e = Editor::new();
        e.open("hello").unwrap();
        assert!(e.command(0x16).is_none());
        e.edit(Edit::SelectAll);
        let input = |purpose| Evidence {
            purpose,
            epoch: 1,
            serial: 3,
        };
        let copy = input(Purpose::Copy);
        assert_eq!(e.physical(copy), [Message::Input(copy)]);
        e.offered(true);
        e.edit(Edit::Insert("new"));
        assert_eq!(e.clipboard.as_deref(), Some("hello"));
        let save = input(Purpose::SaveAs);
        assert_eq!(
            e.physical(save),
            [Message::Input(save), Message::Save("new".into())]
        );
        assert!(e.open("other").is_none());
        e.edit(Edit::Insert("!"));
        e.complete(ResultCode::Saved).unwrap();
        assert_eq!(e.command(0x16), Some(Command::Save));
        assert_eq!(e.save(), Some(Message::Save("new!".into())));
        e.complete(ResultCode::Cancelled).unwrap();
        assert!(e.model.document.dirty());
    }
}
