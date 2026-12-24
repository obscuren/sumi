//! Publication is explicit and occurs after layout. Invocations are checked
//! against both the last publication and the tree as it exists on delivery.
use super::{Id, Kind, Tree};
pub use sumi_exchange::semantics::{
    Bounds, FOCUS, Node, PRESS, Request, Role, Snapshot, Surface, Synthetic,
};
use sumi_exchange::{Error, Result};

pub struct Publisher {
    surface: Surface,
    last: Option<Snapshot>,
}
impl Publisher {
    pub fn new(surface: Surface) -> Self {
        Self {
            surface,
            last: None,
        }
    }
    pub fn publish(&mut self, tree: &Tree) -> Result<&Snapshot> {
        let mut next = collect(tree, self.surface)?;
        if let Some(old) = &self.last {
            next.revision = old.revision;
            if next.nodes != old.nodes {
                next.revision = old.revision.checked_add(1).ok_or(Error::Stale)?
            }
        }
        self.last = Some(next);
        Ok(self.last.as_ref().unwrap())
    }
    /// Return synthetic presses to the application's ordinary command path.
    /// They cannot serve as physical input or fresh consent gestures.
    pub fn receive(&self, tree: &mut Tree, action: Synthetic) -> Result<Option<Synthetic>> {
        let last = self.last.as_ref().ok_or(Error::Stale)?;
        if !action.caller.valid() || action.caller.session != self.surface.session {
            return Err(Error::Denied);
        }
        last.validate(action.request)?;
        let current = collect(tree, self.surface)?;
        if current.nodes != last.nodes {
            return Err(Error::Stale);
        }
        match action.request.action {
            FOCUS => {
                tree.focus(action.request.node).map_err(|_| Error::Stale)?;
                Ok(None)
            }
            PRESS => Ok(Some(action)),
            _ => Err(Error::Invalid),
        }
    }
}
fn collect(t: &Tree, surface: Surface) -> Result<Snapshot> {
    if t.needs_layout {
        return Err(Error::Stale);
    }
    let mut ids = Vec::new();
    t.order(t.root, &mut ids);
    let mut nodes = Vec::new();
    for id in ids {
        let n = &t.nodes[&id];
        let r = n.clip;
        if r.w == 0 || r.h == 0 {
            continue;
        }
        let role = match n.kind {
            Kind::Dialog => Role::Dialog,
            Kind::Label => Role::Text,
            Kind::Button | Kind::Checkbox | Kind::Radio | Kind::MenuItem => Role::Button,
            Kind::Status(_) | Kind::Progress => Role::Text,
            Kind::Field => Role::Field,
            Kind::Secret => Role::Secret,
            Kind::List => Role::List,
            Kind::Menu => Role::Menu,
            Kind::Canvas => Role::Canvas,
            _ => Role::Group,
        };
        let enabled = t.active(id);
        let value = match role {
            Role::Field => t.value(id).map(str::to_owned),
            Role::Menu | Role::List => n
                .rows
                .iter()
                .find(|p| Some(p.0) == n.chosen)
                .map(|p| p.1.to_string()),
            _ => None,
        };
        nodes.push(Node {
            id,
            parent: n.parent,
            role,
            label: n.label.to_string(),
            value,
            bounds: Bounds {
                x: r.x as u32,
                y: r.y as u32,
                w: r.w,
                h: r.h,
            },
            enabled,
            focused: t.focus == Some(id),
            actions: if enabled && (role != Role::Canvas || !n.label.is_empty()) {
                role.actions()
            } else {
                0
            },
        })
    }
    let snapshot = Snapshot {
        surface,
        revision: 1,
        nodes,
    };
    snapshot.check()?;
    Ok(snapshot)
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
        let first = p.publish(&t).unwrap().encode().unwrap();
        t.edit(crate::Edit::Insert("never publish")).unwrap();
        let after = p.publish(&t).unwrap();
        assert_eq!(after.nodes.len(), 3);
        assert_eq!(after.encode().unwrap(), first);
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
        let before = focused.encode().unwrap();
        for edit in [Edit::Preedit("س"), Edit::Insert("سر خاص"), Edit::SelectAll] {
            tree.edit(edit).unwrap();
            assert_eq!(publisher.publish(&tree).unwrap().encode().unwrap(), before);
        }
        assert_eq!(tree.selection(2), None);
        assert_eq!(tree.take_secret(2).unwrap(), "سر خاص");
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
        assert_eq!(p.receive(&mut t, call), Ok(Some(call)));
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
