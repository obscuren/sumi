//! Local command routing. Installing a shortcut never registers an I2 action.
//! Window and document identities must be unique for the application lifetime.
use super::*;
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
