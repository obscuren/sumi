use super::*;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
const LIMIT: usize = 4096;
pub enum Direction {
    Home,
    End,
    Left,
    Right,
}
pub enum Edit<'a> {
    Insert(&'a str),
    Preedit(&'a str),
    Move(Direction, bool),
    SelectAll,
    Delete,
    Backspace,
}
#[derive(Default)]
pub(super) struct Field {
    text: String,
    anchor: usize,
    caret: usize,
    composition: String,
}
pub(super) struct Display {
    pub text: String,
    pub caret: usize,
    pub range: Range<usize>,
    pub composing: bool,
}
fn boundary(text: &str, at: usize) -> usize {
    text.grapheme_indices(true)
        .find(|(i, _)| *i >= at)
        .map_or(text.len(), |(i, _)| i)
}
impl Field {
    fn range(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
    fn left(&self) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .take_while(|i| *i < self.caret)
            .last()
            .unwrap_or(0)
    }
    fn right(&self) -> usize {
        boundary(&self.text, self.caret + 1)
    }
    fn apply(&mut self, e: Edit<'_>) -> Result<(), Error> {
        let mut r = self.range();
        let insertion = match e {
            Edit::Insert(s) | Edit::Preedit(s) => {
                if s.len() > LIMIT - (self.text.len() - r.len()) || s.chars().any(char::is_control)
                {
                    return Err(Error::Text);
                }
                if matches!(e, Edit::Preedit(_)) {
                    self.composition = s.to_owned();
                    return Ok(());
                }
                Some(s)
            }
            Edit::Move(d, extend) => {
                self.caret = match d {
                    Direction::Home => 0,
                    Direction::End => self.text.len(),
                    Direction::Left if !extend && !r.is_empty() => r.start,
                    Direction::Right if !extend && !r.is_empty() => r.end,
                    Direction::Left => self.left(),
                    Direction::Right => self.right(),
                };
                if !extend {
                    self.anchor = self.caret
                }
                None
            }
            Edit::SelectAll => {
                self.anchor = 0;
                self.caret = self.text.len();
                None
            }
            Edit::Delete => {
                if r.is_empty() {
                    r.end = self.right()
                }
                Some("")
            }
            Edit::Backspace => {
                if r.is_empty() {
                    r.start = self.left()
                }
                Some("")
            }
        };
        self.composition.clear();
        if let Some(s) = insertion {
            let end = r.start + s.len();
            self.text.replace_range(r, s);
            // A replacement may join clusters on both sides.
            self.caret = boundary(&self.text, end);
            self.anchor = self.caret
        }
        Ok(())
    }
    pub(super) fn display(&self, secret: bool) -> Display {
        let mut text = self.text.clone();
        let mut range = self.range();
        let mut caret = self.caret;
        let composing = !self.composition.is_empty();
        if composing {
            text.replace_range(range.clone(), &self.composition);
            range.end = range.start + self.composition.len();
            caret = range.end;
        }
        if secret {
            let offset = |i| text[..i].graphemes(true).count();
            range = offset(range.start)..offset(range.end);
            caret = offset(caret);
            text = "*".repeat(text.graphemes(true).count().max(range.end).max(caret));
        }
        Display {
            text,
            caret,
            range,
            composing,
        }
    }
}
impl Tree {
    pub fn value(&self, id: Id) -> Option<&str> {
        let n = self.nodes.get(&id)?;
        (n.kind == Kind::Field).then_some(&n.field.text)
    }
    pub fn selection(&self, id: Id) -> Option<&str> {
        let value = self.value(id)?;
        let r = self.nodes[&id].field.range();
        (!r.is_empty()).then(|| &value[r])
    }
    /// Consuming access reserved for the owning application.
    pub fn take_secret(&mut self, id: Id) -> Result<String, Error> {
        let node = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if node.kind != Kind::Secret {
            return Err(Error::Invalid);
        }
        let text = std::mem::take(&mut node.field).text;
        self.mark(self.nodes[&id].clip);
        Ok(text)
    }
    pub(super) fn cancel_preedit(&mut self) {
        if let Some(id) = self.focus
            && let Some(n) = self.nodes.get_mut(&id)
            && !n.field.composition.is_empty()
        {
            n.field.composition.clear();
            self.mark(self.nodes[&id].clip)
        }
    }
    pub fn edit(&mut self, e: Edit<'_>) -> Result<(), Error> {
        let id = self.focus.ok_or(Error::Inactive)?;
        let n = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if !matches!(n.kind, Kind::Field | Kind::Secret) {
            return Err(Error::Invalid);
        }
        n.field.apply(e)?;
        self.mark(self.nodes[&id].clip);
        Ok(())
    }
}
