//! Which rows a person sees at this moment. A window is laid out as soon as its rows change, but the
//! new picture comes on screen later. A click until then is meant for the old one.
use super::*;

/// A row in a picture: from where to where it goes, and its id.
type Row = (Range<i32>, Id);
/// The rows of each list and table that could be seen.
type Picture = Rc<BTreeMap<Id, Vec<Row>>>;
#[derive(Clone, Default)]
pub(super) struct Pictures {
    /// The one that was painted last. In a cell, as painting changes nothing else.
    painted: RefCell<Option<Picture>>,
    /// One that is on its way to the screen.
    sent: Option<Picture>,
    /// The one on screen. If nobody told what became of a picture, the painted one counts.
    shown: Option<Picture>,
}
impl Tree {
    /// The rows of a list or table that can be seen, as they were last laid out.
    fn rows_seen(&self, id: Id) -> Option<Vec<Row>> {
        let n = self.nodes.get(&id)?;
        let row = |key, place| {
            let r = layout::clip(n.clip, place);
            (r.y..r.y.saturating_add(r.h as i32), key)
        };
        let rows = n.rows_in_place().map(|(_, row, place)| (row.0, place));
        Some(match n.kind {
            Kind::List | Kind::Menu => rows.map(|(key, place)| row(key, place)).collect(),
            Kind::Table => n.shown_rows().map(|(key, place)| row(key, place)).collect(),
            _ => return None,
        })
    }
    /// Keep what these elements show of their rows.
    pub(super) fn picture_painted(&self, seen: &[Id]) {
        let rows = |id: &Id| Some((*id, self.rows_seen(*id)?));
        let picture = seen.iter().filter_map(rows).collect();
        *self.pictures.painted.borrow_mut() = Some(Rc::new(picture))
    }
    /// The picture that was painted last goes to the screen now. From the first one that comes there,
    /// clicks are for the one on screen, until [`picture_ended`](Self::picture_ended) tells of the
    /// next. Without these two calls they are for the one that was painted last.
    pub fn picture_sent(&mut self) {
        self.pictures.sent = self.pictures.painted.borrow().clone()
    }
    /// The picture that was sent is on screen, or never comes there, as when the window was hidden.
    pub fn picture_ended(&mut self, shown: bool) {
        if let Some(sent) = self.pictures.sent.take().filter(|_| shown) {
            self.pictures.shown = Some(sent)
        }
    }
    /// The id of the row that a person sees at this height in a list or table. That is the one in
    /// the last picture, also if the rows changed or scrolled since. `None` if there is none, if it
    /// is gone by now, or while a layout is due. Before the first picture it is the row that would
    /// be there.
    pub fn row_at(&self, id: Id, y: i32) -> Option<Id> {
        if self.needs_layout {
            return None;
        }
        let n = self.nodes.get(&id)?;
        let painted = self.pictures.painted.borrow();
        let at = |rows: &Vec<Row>| Some(rows.iter().find(|row| row.0.contains(&y))?.1);
        let key = match self.pictures.shown.as_ref().or(painted.as_ref()) {
            Some(picture) => at(picture.get(&id)?),
            None => at(&self.rows_seen(id)?),
        }?;
        let there = match &n.table {
            Some(t) => t.find(key).is_some(),
            None => n.rows.iter().any(|row| row.0 == key),
        };
        there.then_some(key)
    }
}
