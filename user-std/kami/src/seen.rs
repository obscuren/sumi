//! What a press is for. Input comes in batches, and a key or a click in one can change the window
//! before the next picture. **Fast input gives the same result as slow input.** So each input works
//! on the window as the input before it left it, and handlers, commands and menus are always those of
//! that window.
//!
//! A person presses what the last picture shows. So what is at the point of each press is looked up
//! before the first input of a batch, and the press then works on the same element in the window of
//! now. If that is not there any more, nothing happens. Keys have no point. They are for what has
//! the focus now.
//!
//! A batch can also have to wait, for a text from the clipboard. Then it is as if it had come in
//! one batch with the keys that asked for the text: [`Look`] is made when it comes.
use super::{state::same, *};
pub(crate) use sumi_ui::table::Spot as InTable;

/// What tells an element from another one that has its id later.
#[derive(Clone)]
pub(crate) struct Element {
    pub id: Id,
    /// Only without a key. Then the id is just a place among others, where something else can be by
    /// now.
    pub label: Option<String>,
    command: Option<Command>,
    /// Where the app keeps whether a box is ticked, which choice or tab is the one, the selection of a
    /// list or a table, and how a split is divided. A field with another text gets another id. These
    /// hold on to the states: what the app let go of could otherwise give its address to a new one,
    /// which would then pass for the same.
    ticked: Option<Binding<bool>>,
    choice: Option<Binding<Id>>,
    selected: Option<Binding<Vec<Id>>>,
    picked: Option<Binding<Picked>>,
    share: Option<Binding<u16>>,
}
impl Element {
    fn new(id: Id, v: &View) -> Self {
        Self {
            id,
            label: v.key.is_none().then(|| v.label.clone()),
            command: v.toolbar.clone(),
            ticked: v.ticked.clone(),
            choice: v.choice.clone(),
            selected: v.selected.clone(),
            picked: v.picked().cloned(),
            share: v.share.clone(),
        }
    }
    /// The same one, whatever its name is now. What the app does in answer to an input can change
    /// the name, as of a drawing that says what is selected.
    pub fn unnamed(self) -> Self {
        Self {
            label: None,
            ..self
        }
    }
    fn is(&self, v: &View) -> bool {
        self.label.as_ref().is_none_or(|label| *label == v.label)
            && self.command == v.toolbar
            && same(&self.ticked, &v.ticked)
            && same(&self.choice, &v.choice)
            && same(&self.selected, &v.selected)
            && same(&self.picked, &v.picked().cloned())
            && same(&self.share, &v.share)
    }
}
/// What a person saw at the point where a mouse button went down or up.
pub(crate) struct Seen {
    pub at: (i32, i32),
    /// In the open menu.
    pub menu: Option<menu::Spot>,
    pub on: Option<Element>,
    /// Where the point is in that element.
    pub within: (i32, i32),
    /// In a table, the row or the column there.
    pub spot: Option<InTable>,
    /// Where the button, the choice or the name of a column is that the point is on.
    place: Option<Rect>,
    /// Whose scroll bar or divider is there. A press is for that, then.
    pub bar: Option<Element>,
}
impl Seen {
    /// Something of Kami's own was there, over whatever the window has at that point.
    #[cfg(any(test, target_os = "sumi"))]
    pub fn nothing(at: (i32, i32)) -> Self {
        Self {
            at,
            menu: None,
            on: None,
            within: (0, 0),
            spot: None,
            place: None,
            bar: None,
        }
    }
    pub fn is_on(&self, element: &Element) -> bool {
        self.on.as_ref().is_some_and(|on| on.id == element.id)
    }
    /// Put the caret at this point of a field. The field can be elsewhere by now.
    pub fn caret(&self, tree: &mut Tree, id: Id, keep: bool, env: &Environment) -> Result<()> {
        if let Some((now, _)) = tree.local_point(id, self.at.0, self.at.1) {
            let x = self.at.0.saturating_sub(now).saturating_add(self.within.0);
            tree.place_caret(id, x, keep, env)?
        }
        Ok(())
    }
}
/// What a person saw when a batch of input came. The window can be another one when it is its turn.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub(crate) struct Look {
    /// For each press and release of a mouse button.
    pub seen: Vec<Option<Seen>>,
    pub rows: sumi_ui::OnScreen,
    /// If the batch has to wait: the last element that there was. A dialog with a higher number has
    /// opened since. Nobody has seen it when they pressed, so nothing here is an answer to it.
    pub last: Option<Id>,
    /// The window asks the desktop for pastes, by the proof of the last press in the batch. So a paste
    /// before that one gets no text. In the other windows of an app no paste does.
    pub pastes: bool,
}
/// What a mouse button went down on, until it goes up.
///
/// The tree has a `Press` with a place and an on or off too, for how it looks and for whoever uses it
/// without Kami. But the tree knows no commands, menus, columns or states of the app, and a `Press` is
/// over as soon as the person moves the focus, as by Tab. This one goes on then, and the release finds
/// nothing in the tree to press.
pub(crate) struct Down {
    pub on: Element,
    pub at: (i32, i32),
    /// In a list, the row there.
    pub row: Option<Id>,
    /// In a table, the row or the column that the person saw there.
    pub spot: Option<InTable>,
    /// Of a button, a choice or the name of a column, where the person saw it. A click on these acts at
    /// the release, also if the window has changed since, see [`Scene::holds`]. The others go by rules
    /// of their own.
    pub place: Option<Rect>,
    /// The row is selected with others. They stay until the button goes up, as all of them could be
    /// dragged. If the pointer moves away first, they stay altogether.
    pub one: bool,
    /// What had the focus. A command is for that.
    pub responder: Option<Id>,
    /// Whether it was on at the press, see [`Scene::is_on`].
    on_then: Option<bool>,
}
impl Scene {
    pub(crate) fn look(&self, x: i32, y: i32) -> Seen {
        let element = |id| self.element(id);
        let on = self.tree.hit(x, y);
        Seen {
            at: (x, y),
            menu: self.spot(x, y),
            place: on.and_then(|id| self.click_place(id, x, y)),
            within: on
                .and_then(|id| self.tree.local_point(id, x, y))
                .unwrap_or_default(),
            spot: on.and_then(|id| self.tree.table_at(id, x, y)),
            on: on.and_then(element),
            bar: self.tree.bar_at(x, y).and_then(element),
        }
    }
    pub(crate) fn element(&self, id: Id) -> Option<Element> {
        Some(Element::new(id, self.controls.views.get(&id)?))
    }
    /// Whether an element is still there, and not behind a dialog that has opened since.
    pub(crate) fn there(&self, element: &Element) -> bool {
        let v = self.controls.views.get(&element.id);
        v.is_some_and(|v| element.is(v)) && self.tree.active(element.id)
    }
    fn click_place(&self, id: Id, x: i32, y: i32) -> Option<Rect> {
        let v = self.controls.views.get(&id)?;
        match (v.kind, self.tree.table_at(id, x, y)) {
            (Kind::Button | Kind::Checkbox | Kind::Radio, _) => self.tree.bounds(id),
            (_, Some(InTable::Column(column))) => self.tree.name_place(id, column),
            _ => None,
        }
    }
    /// Whether the mouse button goes up where a click needs that, see [`Tree::ends_click`].
    pub(crate) fn ends(&self, held: &Down, seen: &Seen) -> bool {
        let Some(place) = held.place else {
            return seen.is_on(&held.on);
        };
        let (id, (x, y)) = (held.on.id, seen.at);
        let on = seen.on.as_ref().map(|on| on.id);
        if let Some(InTable::Column(column)) = held.spot {
            // The name of another column is another thing to press. And this one can be out of view
            // while a row of its table is not.
            let on_name = on == Some(id) && seen.spot == held.spot;
            let in_view = self.tree.name_place(id, column).is_some();
            return on_name || in_view && self.tree.ends_click(id, None, place, x, y);
        }
        self.tree.ends_click(id, on, place, x, y)
    }
    /// What a click on this turns over, if it does that: whether a box or a button is on, or whether
    /// the rows go down by this column. A button with a menu only opens that.
    fn is_on(&self, id: Id, spot: Option<InTable>) -> Option<bool> {
        let v = self.controls.views.get(&id)?;
        match spot {
            Some(InTable::Column(column)) => {
                let by = v.table.as_ref()?.sort?;
                (by.column == column).then_some(by.down)
            }
            _ if v.bar => None,
            _ => self.tree.is_on(id),
        }
    }
    /// Whether the release can still do what the person meant with the press.
    pub(crate) fn holds(&self, held: &Down) -> bool {
        let id = held.on.id;
        if !self.there(&held.on) {
            return false;
        }
        let v = &self.controls.views[&id];
        if (v.bar || v.toolbar.is_some()) && held.responder != self.focused() {
            return false;
        }
        let sorts = match held.spot {
            Some(InTable::Column(column)) => self.tree.sorts(id, column),
            _ => true,
        };
        // If somebody else has turned it over, a click would undo that.
        held.place.is_none() || sorts && held.on_then == self.is_on(id, held.spot)
    }
    /// After the window was made anew: end a click that can not act any more. What was pressed then
    /// does not look so, and the release is for nothing, also if the same is there again by then.
    pub(crate) fn end_lost_click(&mut self) {
        let lost = |held: &Down| held.place.is_some() && !self.holds(held);
        if self.held.as_ref().is_some_and(lost) {
            self.held = None;
            self.tree.unpress()
        }
    }
    pub(crate) fn hold(&self, on: &Option<Element>, seen: &Seen) -> Option<Down> {
        let (on, (x, y)) = (on.clone()?, seen.at);
        let row = self.tree.row_at(on.id, x, y);
        // What is gone at the press can be there again at the release.
        let still = |spot: &InTable| match *spot {
            InTable::Column(key) => self.tree.sorts(on.id, key),
            InTable::Row(key) => row == Some(key),
        };
        let spot = seen.spot.filter(still);
        Some(Down {
            on_then: self.is_on(on.id, spot),
            row,
            spot,
            place: seen.place,
            one: false,
            on,
            at: seen.at,
            responder: self.focused(),
        })
    }
}
