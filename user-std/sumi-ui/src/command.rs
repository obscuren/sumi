//! Local command routing. Installing a shortcut never registers an I2 action.
//! Window and document identities must be unique for the application lifetime.
use super::*;
use semantics::{ArgumentKind, CommandNote, Effect, Snapshot, Surface};
#[cfg(test)]
mod tests;
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Command {
    New,
    Open,
    Save,
    SaveAs,
    Close,
    Quit,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    Print,
    Preferences,
    Custom(String),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Schema {
    None,
    Text,
    Number,
    Flag,
}
#[derive(Clone, Debug)]
pub enum Argument {
    None,
    Text(String),
    Number(i64),
    Flag(bool),
}
impl Schema {
    fn accepts(self, a: &Argument) -> bool {
        match (self, a) {
            (Self::None, Argument::None)
            | (Self::Number, Argument::Number(_))
            | (Self::Flag, Argument::Flag(_)) => true,
            (Self::Text, Argument::Text(t)) => t.len() <= 4096,
            _ => false,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Shortcut {
    pub modifiers: u16,
    pub key: u16,
}
#[derive(Clone)]
pub struct Spec {
    command: Command,
    label: String,
    schema: Schema,
    shortcut: Option<Shortcut>,
    main: bool,
    explained: Option<(String, Effect, bool)>,
    arguments: Vec<String>,
    action: Option<String>,
}
impl Spec {
    pub fn new(command: Command, label: &str, schema: Schema) -> Result<Self, Reject> {
        if label.is_empty() || label.len() > 256 || label.chars().any(char::is_control) {
            return Err(Reject::Invalid);
        }
        if let Command::Custom(id) = &command
            && (id.len() > 128
                || !id.contains('.')
                || id.split('.').any(|p| {
                    p.is_empty()
                        || !p
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                }))
        {
            return Err(Reject::Invalid);
        }
        Ok(Self {
            command,
            label: label.into(),
            schema,
            shortcut: None,
            main: false,
            explained: None,
            arguments: Vec::new(),
            action: None,
        })
    }
    pub fn with_main(mut self) -> Self {
        self.main = true;
        self
    }
    pub fn shortcut(mut self, k: Shortcut) -> Self {
        self.shortcut = Some(k);
        self
    }
    /// Say in one sentence of at most 256 bytes what the command does, what it does to the
    /// person's things, and whether that can be undone. Readers of the window show this as what
    /// the app claims.
    pub fn explain(mut self, what: &str, effect: Effect, undo: bool) -> Result<Self, Reject> {
        if what.is_empty() || what.chars().any(char::is_control) {
            return Err(Reject::Invalid);
        }
        self.explained = Some((what.into(), effect, undo));
        self.describable()
    }
    /// Name the next argument of the exported action, in the order of its method. There are at
    /// most 8, each with another name of at most 32 bytes. The method says of which kind it is.
    pub fn argument(mut self, name: &str) -> Result<Self, Reject> {
        let known = self.arguments.iter().any(|n| n == name);
        if known || name.is_empty() || name.chars().any(char::is_control) {
            return Err(Reject::Invalid);
        }
        self.arguments.push(name.into());
        self.describable()
    }
    /// Describe this command to readers of the window, under the name of the action that does the
    /// same for other programs. [`explain`](Self::explain) it first. This gives nobody the right
    /// to call the action.
    pub fn exported(mut self, action: &str) -> Result<Self, Reject> {
        if self.explained.is_none() {
            return Err(Reject::Invalid);
        }
        self.action = Some(action.into());
        self.describable()
    }
    /// The action that this command is described as.
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }
    /// What a description says of it, with the kinds of the action's arguments. None if it is not
    /// exported, or if it names another number of arguments.
    pub fn note(&self, kinds: &[ArgumentKind], enabled: bool) -> Option<CommandNote> {
        let (what, effect, undo) = self.explained.clone()?;
        let names = self.arguments.iter().cloned();
        (kinds.len() == self.arguments.len()).then_some(CommandNote {
            id: self.action.clone()?,
            label: self.label.clone(),
            what,
            arguments: names.zip(kinds.iter().copied()).collect(),
            effect,
            undo,
            enabled,
        })
    }
    /// Ask the format itself, so that it has the only word on its limits.
    fn describable(self) -> Result<Self, Reject> {
        let mut whole = self.clone();
        let nothing = (String::new(), Effect::Shows, false);
        whole.explained.get_or_insert(nothing);
        whole.action.get_or_insert("none".into());
        let kinds = vec![ArgumentKind::Text; self.arguments.len()];
        let surface = Surface {
            session: 1,
            generation: 1,
            window: 1,
        };
        let mut window = Snapshot::new(surface, 1);
        window.commands.extend(whole.note(&kinds, true));
        window.check().map_err(|_| Reject::Invalid)?;
        Ok(self)
    }
    pub fn label(&self) -> &str {
        &self.label
    }
    pub fn command(&self) -> &Command {
        &self.command
    }
    pub fn binding(&self) -> Option<Shortcut> {
        self.shortcut
    }
}
#[derive(Default)]
pub struct Commands {
    entries: BTreeMap<Command, Spec>,
    bindings: BTreeMap<Shortcut, Command>,
}
impl Commands {
    pub fn add(&mut self, s: Spec) -> Result<(), Reject> {
        if self.entries.len() >= 256 || self.entries.contains_key(&s.command) {
            return Err(Reject::Invalid);
        }
        if let Some(k) = s.shortcut {
            if k.key == 0 || self.bindings.contains_key(&k) {
                return Err(Reject::Invalid);
            }
            self.bindings.insert(k, s.command.clone());
        }
        self.entries.insert(s.command.clone(), s);
        Ok(())
    }
    pub fn lookup(&self, k: Shortcut) -> Option<&Spec> {
        self.get(self.bindings.get(&k)?)
    }
    pub fn get(&self, key: &Command) -> Option<&Spec> {
        self.entries.get(key)
    }
    pub fn iter(&self) -> impl Iterator<Item = &Spec> {
        self.entries.values()
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Target {
    Widget(Id, Id),
    Document(Id),
    Delegate(Id),
    Application,
    Framework,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    Focus,
    Context(Id),
    Bound(Target),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Enabled,
    Disabled,
    Unsupported,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reject {
    Unsupported,
    Disabled,
    Stale,
    Invalid,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Handled,
    Deferred,
    Failed,
}
pub trait Handler {
    fn validate(&self, target: Target, command: &Command, arg: &Argument) -> State;
    fn perform(&mut self, target: Target, command: &Command, arg: &Argument) -> Outcome;
}
#[derive(Clone, Copy)]
pub struct Main {
    pub id: Id,
    pub document: Option<Id>,
}
pub struct Window<'a> {
    pub tree: &'a Tree,
    pub id: Id,
    pub document: Option<Id>,
    pub associated: Option<Main>,
}
pub struct Context<'a> {
    pub key: Option<Window<'a>>,
}
impl Context<'_> {
    fn chain(&self, s: &Spec, origin: Origin) -> Result<Vec<Target>, Reject> {
        use Target::*;
        let mut out = Vec::new();
        let modal = self.key.as_ref().and_then(|w| w.tree.modal);
        if let Some(w) = &self.key {
            if w.id == 0 || w.document == Some(0) {
                return Err(Reject::Invalid);
            }
            let t = w.tree;
            let mut id = match origin {
                Origin::Context(i) => i,
                Origin::Bound(Widget(win, i)) if win == w.id => i,
                _ => t.focus.or(modal).unwrap_or(t.root),
            };
            if !t.active(id) {
                return Err(Reject::Stale);
            }
            loop {
                if out.len() >= MAX_DEPTH || out.contains(&Widget(w.id, id)) {
                    return Err(Reject::Invalid);
                }
                out.push(Widget(w.id, id));
                if Some(id) == modal {
                    break;
                }
                let Some(parent) = t.nodes[&id].parent else {
                    break;
                };
                id = parent;
            }
            if modal.is_none() {
                if let Some(d) = w.document {
                    out.push(Document(d))
                }
                out.push(Delegate(w.id));
                if s.main
                    && let Some(main) = w.associated
                {
                    if main.id == w.id || main.id == 0 || main.document == Some(0) {
                        return Err(Reject::Invalid);
                    }
                    if let Some(d) = main.document
                        && Some(d) != w.document
                    {
                        out.push(Document(d))
                    }
                    out.push(Delegate(main.id));
                }
            }
        } else if matches!(origin, Origin::Context(_)) {
            return Err(Reject::Stale);
        }
        if modal.is_none() {
            out.extend([Application, Framework])
        }
        if let Origin::Bound(target) = origin {
            if !out.contains(&target) {
                return Err(Reject::Stale);
            }
            return Ok(vec![target]);
        }
        Ok(out)
    }
    /// Whether a command could be run now with a right argument. It is unsupported if nothing on
    /// the way from `origin` takes it.
    pub fn state(&self, s: &Spec, origin: Origin, h: &impl Handler) -> State {
        let chain = self.chain(s, origin);
        match chain.and_then(|chain| select(&chain, s, &Argument::None, h)) {
            Ok(_) => State::Enabled,
            Err(Reject::Unsupported) => State::Unsupported,
            Err(_) => State::Disabled,
        }
    }
    pub fn resolve(
        &self,
        s: &Spec,
        origin: Origin,
        arg: Argument,
        h: &impl Handler,
    ) -> Result<Selection, Reject> {
        if !s.schema.accepts(&arg) {
            return Err(Reject::Invalid);
        }
        let chain = self.chain(s, origin)?;
        let target = select(&chain, s, &arg, h)?;
        Ok(Selection {
            spec: s.clone(),
            origin,
            arg,
            target,
            chain,
        })
    }
}
fn select(chain: &[Target], s: &Spec, arg: &Argument, h: &impl Handler) -> Result<Target, Reject> {
    for &target in chain {
        match h.validate(target, &s.command, arg) {
            State::Enabled => return Ok(target),
            State::Disabled => return Err(Reject::Disabled),
            State::Unsupported => {}
        }
    }
    Err(Reject::Unsupported)
}
/// A single-use validated selection. No handler ever runs on a changed route.
pub struct Selection {
    spec: Spec,
    origin: Origin,
    arg: Argument,
    target: Target,
    chain: Vec<Target>,
}
impl Selection {
    pub fn target(&self) -> Target {
        self.target
    }
    pub fn execute(self, c: &Context<'_>, h: &mut impl Handler) -> Result<Outcome, Reject> {
        let chain = c.chain(&self.spec, self.origin)?;
        if self.chain != chain {
            return Err(Reject::Stale);
        }
        let target = select(&chain, &self.spec, &self.arg, h)?;
        if target != self.target {
            return Err(Reject::Stale);
        }
        Ok(h.perform(target, &self.spec.command, &self.arg))
    }
}
