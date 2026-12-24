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
    /// Where the app keeps the selection of a list or a table, and how a split is divided. A field
    /// with another text gets another id. These hold on to the states: what the app let go of could
    /// otherwise give its address to a new one, which would then pass for the same.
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
    /// Whose scroll bar or divider is there. A press is for that, then.
    pub bar: Option<Element>,
}
impl Seen {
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
}
/// What a mouse button went down on, until it goes up.
pub(crate) struct Down {
    pub on: Element,
    pub at: (i32, i32),
    /// In a list, the row there.
    pub row: Option<Id>,
    /// In a table, the row or the column that the person saw there.
    pub spot: Option<InTable>,
    /// The row is selected with others. They stay until the button goes up, as all of them could be
    /// dragged. If the pointer moves away first, they stay altogether.
    pub one: bool,
    /// What had the focus. A command is for that.
    pub responder: Option<Id>,
}
impl Scene {
    pub(crate) fn look(&self, x: i32, y: i32) -> Seen {
        let element = |id| self.element(id);
        let on = self.tree.hit(x, y);
        Seen {
            at: (x, y),
            menu: self.spot(x, y),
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
    pub(crate) fn hold(&self, on: &Option<Element>, seen: &Seen) -> Option<Down> {
        let (on, (x, y)) = (on.clone()?, seen.at);
        let row = self.tree.row_at(on.id, x, y);
        // What is gone at the press can be there again at the release.
        let still = |spot: &InTable| match *spot {
            InTable::Column(key) => self.tree.sorts(on.id, key),
            InTable::Row(key) => row == Some(key),
        };
        Some(Down {
            row,
            spot: seen.spot.filter(still),
            one: false,
            on,
            at: seen.at,
            responder: self.focused(),
        })
    }
}
