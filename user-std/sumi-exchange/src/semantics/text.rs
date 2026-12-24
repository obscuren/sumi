//! A description as the text that a language model reads.
//!
//! Every text from the app is quoted, so none can look like a line or a word of ours. [`Out`] keeps
//! the two apart. Ours is only the wording. What it says is still what the app claims: a state, a
//! number, what a command does, and whether that can be undone.
//!
//! A model server may read signs inside of a text as its own, such as the end of a turn. [`quoted`]
//! takes the `<` out of those that begin with one, like `<|im_end|>`. A server that also reads
//! other signs, such as `[INST]`, is not covered.
//!
//! What a person cannot see is left out ([`sumi_proto::llm::seen`]): an app shows what others wrote,
//! and words in such characters would speak to the model alone. Joiners and variation selectors stay,
//! as some scripts need them, but no more than two in a row.
use super::*;
use out::Out;
use std::fmt;
#[cfg(test)]
mod tests;

/// What [`text`] makes of a window. `Display` prints both.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Text {
    /// The window, what is open, what is selected and the commands.
    pub head: String,
    pub contents: String,
}
impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.head, self.contents)
    }
}
/// The text of a window. The reader gives the names of the app and of the window, since a snapshot
/// has neither. Of a snapshot that [`Snapshot::check`] refuses it says only that, since nobody knows
/// what in it should have been hidden.
pub fn text(app: &str, title: &str, s: &Snapshot) -> Text {
    let mut head = Out::default();
    head.ours("window ").theirs(title);
    head.ours(" of app ").theirs(app).ours("\n");
    if s.check().is_err() {
        head.ours("(the app gave no valid description)\n");
        return Text {
            head: head.done(),
            contents: String::new(),
        };
    }
    if let Some(open) = &s.open {
        thing(head.ours("open: "), open);
        head.ours("\n");
    }
    subject(&mut head, s);
    commands(&mut head, s);
    let mut inside = Out::default();
    contents(&mut inside, s);
    Text {
        head: head.done(),
        contents: inside.done(),
    }
}
mod out {
    use super::super::quoted;
    use sumi_proto::llm::seen;
    /// The text so far. A text from an app is never `'static`, so it can get in only through
    /// `theirs`, which quotes what can be seen of it. Nothing outside of this module can add to it in
    /// another way.
    #[derive(Default)]
    pub struct Out(String);
    impl Out {
        pub fn ours(&mut self, words: &'static str) -> &mut Self {
            self.0.push_str(words);
            self
        }
        pub fn number(&mut self, n: u64) -> &mut Self {
            self.0.push_str(&n.to_string());
            self
        }
        pub fn theirs(&mut self, text: &str) -> &mut Self {
            self.0.push_str(&quoted(&seen(text).collect::<String>()));
            self
        }
        pub fn done(self) -> String {
            self.0
        }
    }
}
fn thing(out: &mut Out, t: &Thing) {
    out.theirs(&t.kind).ours(" ").theirs(&t.name);
    if !t.media.is_empty() {
        out.ours(", type ").theirs(&t.media);
    }
}
fn subject(out: &mut Out, s: &Snapshot) {
    match &s.subject {
        Subject::Nothing => {
            out.ours("selected: nothing\n");
        }
        Subject::Items { node, total, items } => {
            out.ours("selected: ").number(*total);
            let node = s.nodes.iter().find(|n| n.id == *node);
            if let Some(rows) = node.and_then(|n| n.rows) {
                out.ours(" of ").number(rows);
            }
            out.ours("\n");
            // One without a thing and cells says nothing, so it counts as not given.
            let says = |i: &&Item| i.thing.is_some() || !i.cells.is_empty();
            let mut given = 0;
            for i in items.iter().filter(says) {
                item(out.ours("  "), i);
                out.ours("\n");
                given += 1
            }
            not_given(out, total - given)
        }
        Subject::Text { text, total, .. } => {
            out.ours("selected text: ").theirs(text);
            bytes_more(out, total - text.len() as u64);
            out.ours("\n");
        }
    }
}
fn item(out: &mut Out, i: &Item) {
    if let Some(t) = &i.thing {
        thing(out, t)
    }
    let mut before = if i.thing.is_some() {
        ", cells "
    } else {
        "cells "
    };
    for (column, cell) in &i.cells {
        out.ours(before).theirs(column).ours(" ").theirs(cell);
        before = ", "
    }
}
fn commands(out: &mut Out, s: &Snapshot) {
    if s.commands.is_empty() && s.more_commands == 0 {
        out.ours("commands: none\n");
        return;
    }
    out.ours("commands:\n");
    for c in &s.commands {
        out.ours("  ").theirs(&c.id).ours(" ").theirs(&c.label);
        out.ours(match c.effect {
            Effect::Shows => ": shows",
            Effect::Changes => ": changes",
            Effect::Deletes => ": deletes",
            Effect::SendsOut => ": sends something out",
        });
        out.ours(match (c.effect, c.undo) {
            (Effect::Shows, _) => "",
            (_, true) => ", can be undone",
            (_, false) => ", cannot be undone",
        });
        for (name, kind) in &c.arguments {
            let needs = match kind {
                ArgumentKind::Text => ", needs text ",
                ArgumentKind::Number => ", needs number ",
                ArgumentKind::Flag => ", needs yes or no ",
            };
            out.ours(needs).theirs(name);
        }
        if !c.enabled {
            out.ours(", not possible now");
        }
        sentence(out, &c.what);
        out.ours("\n");
    }
    not_given(out, s.more_commands.into())
}
fn not_given(out: &mut Out, n: u64) {
    if n > 0 {
        out.ours("  (").number(n).ours(" more not given)\n");
    }
}
fn bytes_more(out: &mut Out, n: u64) {
    if n > 0 {
        let more = if n == 1 { " byte more" } else { " bytes more" };
        out.ours(", ").number(n).ours(more);
    }
}
fn sentence(out: &mut Out, s: &str) {
    if !s.is_empty() {
        out.ours(". ").theirs(s);
    }
}
fn contents(out: &mut Out, s: &Snapshot) {
    out.ours("contents:\n");
    let inside = Inside::new(&s.nodes);
    // With each node its level, and whether the line it stands under is out of sight.
    let mut next: Vec<_> = s.nodes.first().map(|n| (1, false, n)).into_iter().collect();
    while let Some((mut level, mut above, n)) = next.pop() {
        if !is_shell(n) {
            (0..level).for_each(|_| {
                out.ours("  ");
            });
            node(out, n, inside.rows_shown(n), above);
            out.ours("\n");
            level += 1;
            above = n.bounds.is_none()
        }
        let parts = inside.parts(n).iter().rev();
        next.extend(parts.map(|n| (level, above, *n)))
    }
    if s.cut_short {
        out.ours("(cut short)\n");
    }
}
/// What is in what. A snapshot has what is on screen first, so what is in a node can be far from it.
struct Inside<'a>(BTreeMap<u64, Vec<&'a Node>>);
impl<'a> Inside<'a> {
    fn new(nodes: &'a [Node]) -> Self {
        let mut inside: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for n in nodes {
            if let Some(parent) = n.parent {
                inside.entry(parent).or_default().push(n)
            }
        }
        Self(inside)
    }
    /// The nodes directly in this one.
    fn parts(&self, n: &Node) -> &[&'a Node] {
        self.0.get(&n.id).map_or(&[], Vec::as_slice)
    }
    /// The first and the last row on screen of a table, a list or a tree.
    ///
    /// The rows of a tree may be in each other and in groups. Those of a table or list stand
    /// directly in it, or in a group without a line. What is in another table, list or tree is a
    /// row of that one, so no node is looked at for two of them.
    fn rows_shown(&self, n: &Node) -> Option<(u64, u64)> {
        if role(n.role).1 != Own::Rows {
            return None;
        }
        let mut shown: Option<(u64, u64)> = None;
        let mut next = self.parts(n).to_vec();
        while let Some(part) = next.pop() {
            let row = matches!(part.role, Role::Row | Role::Item | Role::TreeRow);
            if let (true, Some(_), Some(p)) = (row, part.bounds, part.position) {
                let (first, last) = shown.unwrap_or((p.at, p.at));
                shown = Some((first.min(p.at), last.max(p.at)))
            }
            let more = if n.role == Role::Tree {
                row || part.role == Role::Group
            } else {
                is_shell(part)
            };
            if more {
                next.extend(self.parts(part))
            }
        }
        shown
    }
}
/// A group whose line would be only its word, wherever it is. It just holds others together, so it
/// gets no line, and they stand one level less deep.
fn is_shell(n: &Node) -> bool {
    if n.role != Role::Group {
        return false;
    }
    let mut line = Out::default();
    node(&mut line, n, None, true);
    line.done() == role(Role::Group).0
}
/// What a role says that the others do not.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Own {
    Nothing,
    /// Which of its rows are on screen.
    Rows,
    /// Its place belongs to its name.
    Row,
    /// `off` if it is not on.
    Switch,
    /// That it is empty.
    Field,
    /// That nobody is told what is in it. Without this it would seem to be filled in, as an empty
    /// field says so.
    Secret,
    /// How far it is scrolled, as its place.
    Scroll,
}
fn role(role: Role) -> (&'static str, Own) {
    match role {
        Role::Group => ("group", Own::Nothing),
        Role::Dialog => ("dialog", Own::Nothing),
        Role::Text => ("text", Own::Nothing),
        Role::Button => ("button", Own::Nothing),
        Role::Field => ("field", Own::Field),
        Role::Secret => ("password field", Own::Secret),
        Role::List => ("list", Own::Rows),
        Role::Menu => ("menu", Own::Nothing),
        Role::Canvas => ("drawing", Own::Nothing),
        Role::Item => ("item", Own::Nothing),
        Role::Checkbox => ("checkbox", Own::Switch),
        Role::Choice => ("choice", Own::Switch),
        Role::Table => ("table", Own::Rows),
        Role::Row => ("row", Own::Row),
        Role::Header => ("column", Own::Nothing),
        Role::Tree => ("tree", Own::Rows),
        Role::TreeRow => ("tree row", Own::Nothing),
        Role::Image => ("image", Own::Nothing),
        Role::Progress => ("progress", Own::Nothing),
        Role::Status => ("status line", Own::Nothing),
        Role::Scroll => ("scroll area", Own::Scroll),
        Role::Split => ("split", Own::Nothing),
        Role::Tab => ("tab", Own::Nothing),
        Role::Code => ("code", Own::Nothing),
    }
}
/// The line of a node, without its spaces and its end. If what is `above` it is out of sight, it
/// need not say that it is too.
fn node(out: &mut Out, n: &Node, rows_shown: Option<(u64, u64)>, above: bool) {
    if n.is_private() {
        out.ours("(private part)");
        return;
    }
    let (word, own) = role(n.role);
    out.ours(word);
    if !n.label.is_empty() {
        out.ours(" ").theirs(&n.label);
    }
    let value = n.value.as_deref().unwrap_or_default();
    if !value.is_empty() {
        out.ours(": ").theirs(value);
    }
    if let Some(p) = n.position {
        place(out, own, p)
    }
    if let Some(t) = &n.thing {
        thing(out.ours(", "), t)
    }
    if let Some(rows) = n.rows {
        out.ours(", ").number(rows).ours(" rows");
    }
    match rows_shown {
        Some((only, last)) if only == last => {
            out.ours(", row ").number(only).ours(" shown");
        }
        Some((first, last)) => {
            out.ours(", rows ").number(first);
            out.ours(" to ").number(last).ours(" shown");
        }
        None => {}
    }
    let has = |state| n.states & state != 0;
    let only = |state, other| has(state) && !has(other);
    // In the order they are printed. Of two that contradict each other neither is said.
    let words = [
        (has(state::SELECTED), ", selected"),
        (has(state::CHECKED), ", on"),
        (own == Own::Switch && !has(state::CHECKED), ", off"),
        (only(state::EXPANDED, state::COLLAPSED), ", expanded"),
        (only(state::COLLAPSED, state::EXPANDED), ", collapsed"),
        (has(state::BUSY), ", busy"),
        (only(state::SORTED_UP, state::SORTED_DOWN), ", sorted up"),
        (only(state::SORTED_DOWN, state::SORTED_UP), ", sorted down"),
        (has(state::REQUIRED), ", required"),
        (has(state::READ_ONLY), ", read only"),
        (!n.enabled, ", disabled"),
        (n.focused, ", focused"),
        (
            own == Own::Field && value.is_empty() && n.more == 0,
            ", empty",
        ),
        (own == Own::Secret, ", content never told"),
        (n.bounds.is_none() && !above, ", out of sight"),
    ];
    for (_, word) in words.into_iter().filter(|(applies, _)| *applies) {
        out.ours(word);
    }
    bytes_more(out, n.more);
    let mut before = ", cells ";
    for cell in &n.cells {
        out.ours(before).theirs(cell);
        before = " | "
    }
    sentence(out, &n.description);
}
fn place(out: &mut Out, own: Own, p: Position) {
    match own {
        // Pixels mean nothing to a reader. With one place there is nothing to scroll.
        Own::Scroll if p.of == 1 => {}
        Own::Scroll => {
            let (done, all) = (u128::from(p.at - 1), u128::from(p.of - 1));
            let percent = match done * 100 / all {
                // Only the start is 0. Rounding down keeps 100 for the end.
                0 if done > 0 => 1,
                percent => percent as u64,
            };
            out.ours(", scrolled to ").number(percent).ours("%");
        }
        _ => {
            out.ours(if own == Own::Row { " " } else { ", " });
            out.number(p.at).ours(" of ").number(p.of);
        }
    }
}
