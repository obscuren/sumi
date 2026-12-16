use super::*;
use Command::*;
use Target::*;
#[derive(Default)]
struct Editor {
    state: std::collections::BTreeMap<Target, State>,
    ran: Vec<Target>,
}
impl Handler for Editor {
    fn validate(&self, t: Target, _: &Command, _: &Argument) -> State {
        self.state.get(&t).copied().unwrap_or(State::Unsupported)
    }
    fn perform(&mut self, t: Target, _: &Command, _: &Argument) -> Outcome {
        self.ran.push(t);
        Outcome::Deferred
    }
}
fn tree() -> Tree {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Field)).unwrap();
    t.add(1, Node::new(3, Kind::Dialog)).unwrap();
    t.add(3, Node::new(4, Kind::Button)).unwrap();
    t.focus(2).unwrap();
    t
}
fn ctx(t: &Tree) -> Context<'_> {
    Context {
        key: Some(Window {
            tree: t,
            id: 7,
            document: Some(9),
            associated: Some(Main {
                id: 8,
                document: Some(10),
            }),
        }),
    }
}
fn spec() -> Spec {
    Spec::new(Save, "Save", Schema::None).unwrap().with_main()
}
#[test]
fn chain_and_execution_stop_at_first_handler() {
    let mut t = tree();
    let mut h = Editor::default();
    let spec = spec();
    let validate = |t: &Tree, h: &Editor| ctx(t).resolve(&spec, Origin::Focus, Argument::None, h);
    assert_eq!(
        ctx(&t).chain(&spec, Origin::Focus).unwrap(),
        [
            Widget(7, 2),
            Widget(7, 1),
            Document(9),
            Delegate(7),
            Document(10),
            Delegate(8),
            Application,
            Framework
        ]
    );
    h.state.insert(Application, State::Enabled);
    h.state.insert(Document(10), State::Enabled);
    h.state.insert(Widget(7, 2), State::Disabled);
    assert_eq!(validate(&t, &h).err(), Some(Reject::Disabled));
    h.state.clear();
    assert_eq!(validate(&t, &h).err(), Some(Reject::Unsupported));
    h.state.insert(Document(10), State::Enabled);
    h.state.insert(Application, State::Enabled);
    let a = validate(&t, &h).unwrap();
    t.focus(4).unwrap();
    assert_eq!(a.execute(&ctx(&t), &mut h), Err(Reject::Stale));
    let a = validate(&t, &h).unwrap();
    assert_eq!(a.execute(&ctx(&t), &mut h), Ok(Outcome::Deferred));
    assert_eq!(h.ran, [Document(10)]);
    let a = validate(&t, &h).unwrap();
    h.state.remove(&Document(10));
    assert_eq!(a.execute(&ctx(&t), &mut h), Err(Reject::Stale));
    assert_eq!(h.ran.len(), 1)
}
#[test]
fn modal_context_and_bound_actions_cannot_escape() {
    let mut t = tree();
    let mut h = Editor::default();
    let s = spec();
    h.state.insert(Application, State::Enabled);
    h.state.insert(Widget(7, 4), State::Enabled);
    let a = ctx(&t)
        .resolve(&s, Origin::Context(4), Argument::None, &h)
        .unwrap();
    t.focus(4).unwrap();
    assert_eq!(a.execute(&ctx(&t), &mut h), Ok(Outcome::Deferred));
    assert_eq!(
        ctx(&t)
            .resolve(&s, Origin::Bound(Document(9)), Argument::None, &h)
            .err(),
        Some(Reject::Unsupported)
    );
    let a = ctx(&t)
        .resolve(&s, Origin::Bound(Widget(7, 4)), Argument::None, &h)
        .unwrap();
    t.remove(4).unwrap();
    assert!(a.execute(&ctx(&t), &mut h).is_err());
    t.modal(Some(3)).unwrap();
    assert_eq!(ctx(&t).chain(&s, Origin::Focus).unwrap(), [Widget(7, 3)]);
    assert!(ctx(&t).chain(&s, Origin::Context(2)).is_err());
    assert!(ctx(&t).chain(&s, Origin::Bound(Application)).is_err());
}
#[test]
fn associated_window_cycles_and_shared_documents() {
    let t = tree();
    let mut c = ctx(&t);
    c.key.as_mut().unwrap().associated = Some(Main {
        id: 7,
        document: None,
    });
    assert!(c.chain(&spec(), Origin::Focus).is_err());
    c.key.as_mut().unwrap().associated = Some(Main {
        id: 8,
        document: Some(9),
    });
    assert_eq!(
        c.chain(&spec(), Origin::Focus)
            .unwrap()
            .iter()
            .filter(|x| **x == Document(9))
            .count(),
        1
    );
}
#[test]
fn shortcuts_and_argument_schema_are_local() {
    let t = tree();
    let mut table = Commands::default();
    let k = Shortcut {
        modifiers: 1,
        key: 31,
    };
    table.add(spec().shortcut(k)).unwrap();
    assert!(
        table
            .add(Spec::new(Copy, "Copy", Schema::None).unwrap().shortcut(k))
            .is_err()
    );
    assert!(Spec::new(Custom("notNamespaced".into()), "Foo", Schema::Text).is_err());
    let s = table.lookup(k).unwrap();
    assert_eq!(s.command(), &Save);
    assert_eq!(
        ctx(&t)
            .resolve(
                s,
                Origin::Focus,
                Argument::Text("arg".into()),
                &Editor::default()
            )
            .err(),
        Some(Reject::Invalid)
    );
}
