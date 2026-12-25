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
use std::time::Duration;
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
    /// In a paragraph, the letter there.
    pub letter: Option<sumi_ui::Letter>,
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
            letter: None,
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
    /// The version of it that the person saw at the press, see [`View::only_as_shown`].
    saw: Option<u64>,
    /// Whether the person saw what has to be in view, and for long enough, see
    /// [`View::only_with_in_view`] and [`View::only_after_seeing`].
    saw_all: bool,
}
impl Scene {
    /// Whether a press on this element counts for what it is by now, if the person `saw` this version
    /// of it. One without a version always counts.
    pub(crate) fn as_shown(&self, id: Id, saw: Option<u64>) -> bool {
        let now = self.tree.version(id);
        now.is_none() || now == saw
    }
    /// After Tab or a press of the mouse button. The person goes by the picture. If that did not show
    /// what has the focus by now as it is, they wanted to get to something else.
    pub(crate) fn focus_unseen(&self, from: Option<Id>) {
        if self
            .focused()
            .is_some_and(|id| !self.as_shown(id, self.tree.saw(id)))
        {
            self.focus_unasked(Unasked {
                from,
                clicked: false,
            });
        }
    }
    /// The same for a key that comes now.
    pub(crate) fn key_as_shown(&self) -> bool {
        self.focused().is_none_or(|id| self.element_as_shown(id))
    }
    pub(crate) fn element_as_shown(&self, id: Id) -> bool {
        self.as_shown(id, self.tree.saw(id)) && self.saw_all(id) && self.saw_long(id)
    }
    /// A picture is on the screen `at` this time, or for `None` nobody knows whether it is.
    pub(crate) fn seen_at(&mut self, at: Option<u64>) {
        let old = std::mem::take(&mut self.since);
        let ids = self
            .controls
            .views
            .iter()
            .filter(|(_, v)| v.version.is_some());
        let since = ids.filter_map(|(id, _)| {
            // Nobody has read what is cut off.
            let version = self.tree.saw(*id).filter(|_| self.tree.saw_whole(*id))?;
            let before = old.get(id).filter(|its| its.0 == version);
            Some((*id, (version, before.map(|its| its.1).or(at)?)))
        });
        self.since = since.collect()
    }
    /// Whether what this element waits for was on the screen long enough when the input came that is
    /// handled now.
    fn saw_long(&self, id: Id) -> bool {
        let views = &self.controls.views;
        let Some(after) = views.get(&id).map(|v| &v.after) else {
            return true;
        };
        let now = self.pressed.or(self.time);
        let long = |id: &Id, time: Duration| {
            let Some(now) = now else {
                return false;
            };
            let its = self
                .tree
                .version(*id)
                .filter(|its| self.tree.saw(*id) == Some(*its));
            self.since.get(id).is_some_and(|(version, since)| {
                let seen = now.checked_sub(*since);
                its == Some(*version) && seen.is_some_and(|its| u128::from(its) >= time.as_nanos())
            })
        };
        after.iter().all(|(key, time)| {
            let mut its = views.iter().filter(|(_, v)| v.key == Some(*key)).peekable();
            its.peek().is_some() && its.all(|(id, _)| long(id, *time))
        })
    }
    /// Whether the person sees all that has to be in view for a press on this element. If two have
    /// the same key, both have to be.
    fn saw_all(&self, id: Id) -> bool {
        let views = &self.controls.views;
        let Some(with) = views.get(&id).map(|v| &v.with) else {
            return true;
        };
        with.iter().all(|key| {
            let mut its = views.iter().filter(|(_, v)| v.key == Some(*key)).peekable();
            its.peek().is_some() && its.all(|(id, _)| self.tree.saw_whole(*id))
        })
    }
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
            letter: on.and_then(|id| self.tree.text_at(id, x, y)),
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
            (Kind::Button | Kind::Checkbox | Kind::Radio | Kind::Chip | Kind::Remove, _) => {
                self.tree.bounds(id)
            }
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
        held.place.is_none()
            || sorts
                && held.on_then == self.is_on(id, held.spot)
                && self.as_shown(id, held.saw)
                && held.saw_all
                && self.saw_all(id)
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
            saw: self.tree.saw(on.id),
            saw_all: self.saw_all(on.id) && self.saw_long(on.id),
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
