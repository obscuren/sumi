//! Which rows a person sees at this moment. A window is laid out as soon as its rows change, but the
//! new picture comes on screen later. A click until then is meant for the old one. The same goes for an
//! element with a version: a person who has not seen this version of it cannot mean it.
use super::*;

/// A row in a picture: where it could be seen, and its id.
type Row = (Rect, Id);
/// The rows of each list and table that could be seen.
type Rows = BTreeMap<Id, Vec<Row>>;
/// The version of each element that has one and could be seen.
type Versions = BTreeMap<Id, u64>;
/// The lines of each paragraph that could be seen, if something can be selected in it.
type Texts = BTreeMap<Id, Rc<selecting::SeenText>>;
struct Shown {
    rows: Rows,
    texts: Texts,
    versions: Versions,
    /// The elements that could be seen to their edges.
    whole: BTreeSet<Id>,
    /// The lists and tables that a person has seen when this picture is on screen: those in it, and
    /// those in the ones before that are still in the window.
    lists: BTreeSet<Id>,
}
type Picture = Rc<Shown>;
/// The rows that a person saw at some moment, see [`Tree::on_screen`].
#[derive(Clone, Default)]
pub struct OnScreen(Option<Picture>);
/// Where two pictures show the same row.
fn same(a: &Rows, b: &Rows) -> Rows {
    let rows = |a: &[Row], b: &[Row]| -> Vec<Row> {
        let all = a.iter().flat_map(|a| b.iter().map(move |b| (a, b)));
        let same = all.filter(|(a, b)| a.1 == b.1);
        same.map(|(a, b)| (layout::clip(a.0, b.0), a.1)).collect()
    };
    let both = a
        .iter()
        .filter_map(|(id, a)| Some((*id, rows(a, b.get(id)?))));
    both.collect()
}
/// The versions that two pictures both have.
fn same_versions(a: &Versions, b: &Versions) -> Versions {
    let both = a.iter().filter(|(id, version)| b.get(id) == Some(version));
    both.map(|(id, version)| (*id, *version)).collect()
}
/// The lines that two pictures show at the same place.
fn same_texts(a: &Texts, b: &Texts) -> Texts {
    let both = |(id, a): (&Id, &Rc<selecting::SeenText>)| Some((*id, a.both(b.get(id)?).into()));
    a.iter().filter_map(both).collect()
}
/// A press on an element, from then to the release. Rows, places and pictures can change meanwhile.
#[derive(Clone, Copy)]
pub(super) struct Press {
    pub on: Id,
    pub kind: Kind,
    /// Where the element was, or in a list the row.
    pub place: Rect,
    /// In a list, the row that a person saw there.
    pub row: Option<Id>,
    /// Whether it was on, see [`Node::is_on`].
    on_then: Option<bool>,
}
impl Node {
    /// Of a box, or of a button that can look pressed in, whether it is on. A click turns that over.
    /// A choice or a tab always means the same: this one.
    fn is_on(&self) -> Option<bool> {
        match self.kind {
            Kind::Checkbox => Some(self.checked),
            Kind::Button if self.tab.is_none() => Some(self.latched),
            _ => None,
        }
    }
}
#[derive(Clone, Default)]
pub(super) struct Pictures {
    /// The one that was painted last. In a cell, as painting changes nothing else.
    painted: RefCell<Option<Picture>>,
    /// One that is on its way to the screen.
    sent: Option<Picture>,
    /// The one on screen, or after a drop what is on screen for certain. If nobody told what became
    /// of a picture, the painted one counts.
    shown: Option<Picture>,
    /// The one that was on screen when the input being handled now came. `None` between inputs.
    then: Option<Picture>,
}
impl Pictures {
    /// What a person has seen for certain. One that is on its way may never come on screen.
    fn seen(&self) -> Option<Picture> {
        let painted = self.painted.borrow().clone();
        let untold = painted.filter(|_| self.sent.is_none());
        self.shown.clone().or(untold)
    }
}
impl Tree {
    /// The rows of a list or table that can be seen, as they were last laid out.
    fn rows_seen(&self, id: Id) -> Option<Vec<Row>> {
        let n = self.nodes.get(&id)?;
        let row = |key, place| (layout::clip(n.clip, place), key);
        let rows = n.rows_in_place().map(|(_, row, place)| (row.0, place));
        Some(match n.kind {
            Kind::List | Kind::Menu => rows.map(|(key, place)| row(key, place)).collect(),
            Kind::Table => n.shown_rows().map(|(key, place)| row(key, place)).collect(),
            _ => return None,
        })
    }
    /// Keep what these elements show of their rows.
    pub(super) fn picture_painted(&self, seen: &[Id], scale: u8) {
        let rows = |id: &Id| Some((*id, self.rows_seen(*id)?));
        let rows: Rows = seen.iter().filter_map(rows).collect();
        let before = self.pictures.seen();
        let before = before.iter().flat_map(|picture| &picture.lists);
        let still = before.filter(|id| self.nodes.contains_key(id));
        let lists = still.chain(rows.keys()).copied().collect();
        let versions = seen.iter().filter_map(|id| Some((*id, self.version(*id)?)));
        let versions = versions.collect();
        let whole = |id: &&Id| {
            let n = self.nodes.get(id);
            n.is_some_and(|n| n.rect == n.clip && self.is_named(n, scale))
        };
        *self.pictures.painted.borrow_mut() = Some(Rc::new(Shown {
            rows,
            texts: seen
                .iter()
                .filter_map(|id| Some((*id, self.text_seen(*id)?)))
                .collect(),
            versions,
            whole: seen.iter().filter(whole).copied().collect(),
            lists,
        }))
    }
    /// Whether some part of this list or table was on screen since it is in the window.
    pub(super) fn was_shown(&self, id: Id) -> bool {
        self.pictures.seen().is_some_and(|p| p.lists.contains(&id))
    }
    /// The picture that was painted last goes to the screen now. From the first one that comes there,
    /// clicks are for the one on screen, until [`picture_ended`](Self::picture_ended) tells of the
    /// next. Without these two calls they are for the one that was painted last.
    pub fn picture_sent(&mut self) {
        self.pictures.sent = self.pictures.painted.borrow().clone()
    }
    /// The picture that was painted last does not go to the screen, so nobody will see it.
    pub fn picture_refused(&mut self) {
        *self.pictures.painted.borrow_mut() = self.pictures.sent.clone()
    }
    /// The picture that was sent is on screen, or it was dropped. A dropped one can still have come
    /// there: the desktop also drops one that it took over just before, as when the window gets
    /// another size. So until the next one is shown, only a row that both have at a place counts.
    pub fn picture_ended(&mut self, shown: bool) {
        let Some(sent) = self.pictures.sent.take() else {
            return;
        };
        self.pictures.shown = Some(match &self.pictures.shown {
            _ if shown => sent,
            Some(before) => Rc::new(Shown {
                rows: same(&before.rows, &sent.rows),
                texts: same_texts(&before.texts, &sent.texts),
                versions: same_versions(&before.versions, &sent.versions),
                whole: before.whole.intersection(&sent.whole).copied().collect(),
                lists: before.lists.clone(),
            }),
            None => Rc::new(Shown {
                rows: sent.rows.clone(),
                texts: sent.texts.clone(),
                // It may never have come on screen, and then nobody saw any.
                versions: Versions::new(),
                whole: BTreeSet::new(),
                lists: BTreeSet::new(),
            }),
        })
    }
    /// What a person sees now. Input that has to wait is for that, see [`look_at`](Self::look_at).
    pub fn on_screen(&self) -> OnScreen {
        let on_its_way = || {
            let painted = self.pictures.painted.borrow().clone()?;
            Some(Rc::new(Shown {
                rows: painted.rows.clone(),
                texts: painted.texts.clone(),
                versions: Versions::new(),
                whole: BTreeSet::new(),
                lists: painted.lists.clone(),
            }))
        };
        OnScreen(self.pictures.seen().or_else(on_its_way))
    }
    /// The [`version`](Node::version) of this element now.
    pub fn version(&self, id: Id) -> Option<u64> {
        self.nodes.get(&id)?.version
    }
    /// The version of this element that a person saw when the input came that is handled now, or sees
    /// if none is. `None` if it had none, could not be seen, or was in no picture that is on screen
    /// for certain. Unlike a click on a row, this never goes by what is only on its way there.
    pub fn saw(&self, id: Id) -> Option<u64> {
        self.at_the_press()?.versions.get(&id).copied()
    }
    /// Whether a person saw this element to its edges, in the same picture as [`saw`](Self::saw).
    pub fn saw_whole(&self, id: Id) -> bool {
        self.at_the_press().is_some_and(|p| p.whole.contains(&id))
    }
    fn at_the_press(&self) -> Option<Picture> {
        let then = self.pictures.then.clone();
        then.or_else(|| self.pictures.seen())
    }
    /// From here on clicks are for these rows. Handle what was pressed then, and call this with the
    /// default after that: clicks are for the picture on screen again.
    ///
    /// Which lists a person has seen stays as it is.
    pub fn look_at(&mut self, seen: OnScreen) {
        self.pictures.then = seen.0
    }
    /// The id of the row of a list or table that a person sees at this point. That is the one in the
    /// last picture, also if the rows changed or scrolled since, or if the list is elsewhere now.
    /// Before the first picture it is the row that would be there.
    ///
    /// `None` if there was no row of it at that point, if the row is gone by now, while a layout is
    /// due, or where a dropped picture and the one before differ.
    pub fn row_at(&self, id: Id, x: i32, y: i32) -> Option<Id> {
        self.row_under(id, x, y).map(|row| row.1)
    }
    /// The lines of a paragraph in the picture that clicks are for, or before the first picture those
    /// that would be there.
    pub(super) fn text_shown(&self, id: Id) -> Option<Rc<selecting::SeenText>> {
        if self.needs_layout || !self.is_selectable(id) {
            return None;
        }
        let painted = self.pictures.painted.borrow();
        let Pictures { then, shown, .. } = &self.pictures;
        match then.as_ref().or(shown.as_ref()).or(painted.as_ref()) {
            Some(picture) => picture.texts.get(&id).cloned(),
            None => self.text_seen(id),
        }
    }
    fn row_under(&self, id: Id, x: i32, y: i32) -> Option<Row> {
        if self.needs_layout {
            return None;
        }
        let n = self.nodes.get(&id)?;
        let painted = self.pictures.painted.borrow();
        let at = |rows: &Vec<Row>| rows.iter().find(|row| contains(row.0, x, y)).copied();
        let Pictures { then, shown, .. } = &self.pictures;
        let row = match then.as_ref().or(shown.as_ref()).or(painted.as_ref()) {
            Some(picture) => at(picture.rows.get(&id)?),
            None => at(&self.rows_seen(id)?),
        }?;
        let there = match &n.table {
            Some(t) => t.find(row.1).is_some(),
            None => n.has_row(row.1),
        };
        there.then_some(row)
    }
    /// What to remember of a press on this element. The row of a list is not chosen before the
    /// release.
    pub(super) fn press_of(&self, id: Id, x: i32, y: i32) -> Press {
        let n = &self.nodes[&id];
        let list = matches!(n.kind, Kind::List | Kind::Menu);
        let row = list.then(|| self.row_under(id, x, y)).flatten();
        Press {
            on: id,
            kind: n.kind,
            place: row.map_or(n.clip, |row| row.0),
            row: row.map(|row| row.1),
            on_then: n.is_on(),
        }
    }
    /// Whether a press can still act: the element is there and takes input, and nobody else has turned
    /// it on or off. If somebody has, a click would do the opposite of what the person wants.
    pub(super) fn holds(&self, press: &Press) -> bool {
        let same = |n: &Node| match press.row {
            Some(_) => matches!(n.kind, Kind::List | Kind::Menu),
            None => n.kind == press.kind && n.is_on() == press.on_then,
        };
        self.nodes.get(&press.on).is_some_and(same) && self.active(press.on)
    }
    /// Whether a box or a button that a click turns over is on. `None` for all others.
    pub fn is_on(&self, id: Id) -> Option<bool> {
        self.nodes.get(&id)?.is_on()
    }
    pub(super) fn is_pressed(&self, id: Id) -> bool {
        self.pressed.is_some_and(|press| press.on == id)
    }
    /// Choose the pressed row, if the pointer is still where that was or is on it now.
    pub(super) fn release_row(&mut self, press: Press, x: i32, y: i32) -> Option<Id> {
        let (list, row) = (press.on, press.row?);
        let on_it = contains(press.place, x, y) || self.row_at(list, x, y) == Some(row);
        if !on_it || !self.choose_row(list, row) {
            return None;
        }
        // The next layout brings it into view if it is cut off.
        self.nodes.get_mut(&list)?.loose = false;
        Some(list)
    }
    /// Make this the chosen row of a list or menu, which keys go on from. The rows stay where they
    /// are, so that a menu can open beside this one. Returns whether there is such a row.
    pub fn choose_row(&mut self, id: Id, row: Id) -> bool {
        let Some(n) = self.nodes.get_mut(&id).filter(|n| n.has_row(row)) else {
            return false;
        };
        n.chosen = Some(row);
        n.loose = true;
        self.mark(self.nodes[&id].clip);
        self.stale(id);
        true
    }
}
