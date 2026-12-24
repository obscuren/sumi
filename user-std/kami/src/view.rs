use super::{state::same, *};
/// An immutable snapshot of one selection. Rich data is opaque and must
/// represent the same selection as the plain fallback.
#[derive(PartialEq, Eq)]
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub struct ClipboardSelection {
    pub(crate) revision: u64,
    pub(crate) text: String,
    pub(crate) rich: Option<Vec<u8>>,
}
impl ClipboardSelection {
    /// Pass the actual field secrecy flag. A secret selection can never
    /// be advertised, even through the plain representation.
    pub fn rich(
        revision: u64,
        text: String,
        bytes: Vec<u8>,
        secret: bool,
    ) -> sumi::clipboard::Result<Self> {
        sumi::clipboard::RichSelection::new(&text, &bytes, secret)?;
        Ok(Self {
            revision,
            text,
            rich: Some(bytes),
        })
    }
}
/// The source chooses the operation. Only a published Move permits removal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DragOperation {
    Copy,
    Move,
}

/// Snapshot of the range under a primary press. Change the revision on
/// every selection or document change, even if the bytes stay identical.
#[derive(PartialEq, Eq)]
pub struct DragText {
    pub(crate) revision: u64,
    pub(crate) text: String,
    pub(crate) operation: DragOperation,
}
impl DragText {
    /// Pass the actual field secrecy flag. The broker bounds the UTF-8 data.
    pub fn new(
        revision: u64,
        text: String,
        operation: DragOperation,
        secret: bool,
    ) -> Option<Self> {
        (!secret && !text.is_empty()).then_some(Self {
            revision,
            text,
            operation,
        })
    }
}
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub(crate) struct DragActions {
    pub select: Box<dyn Fn(i32, i32) -> Option<DragText>>,
    pub remove: Box<dyn Fn(u64)>,
}
type DropText = Box<dyn Fn(&str, DragOperation) -> bool>;
type RichHandler = Box<dyn Fn(&[u8]) -> bool>;

// Executed only by the Sumi event loop and the host dispatcher tests.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub(crate) struct ClipboardActions {
    pub selection: Box<dyn Fn() -> Option<ClipboardSelection>>,
    pub remove: Box<dyn Fn(u64)>,
}
type KeyHandler = Box<dyn Fn(u16, u16, bool) -> bool>;
type TextHandler = Box<dyn Fn(&str) -> bool>;
type Draw = Box<dyn Fn(Rect, &mut Canvas<'_>)>;
pub(crate) struct Action {
    pub command: Command,
    pub enabled: Box<dyn Fn(Option<Id>) -> bool>,
    pub invoke: Box<dyn Fn(Option<Id>)>,
}
pub struct View {
    pub(crate) window_title: Option<String>,
    pub(crate) checked: bool,
    /// For a choice, where the app keeps the answer.
    pub(crate) group: u64,
    /// Where the app keeps whether a box is ticked, or which choice or tab is the one.
    pub(crate) ticked: Option<Binding<bool>>,
    pub(crate) choice: Option<Binding<Id>>,
    pub(crate) default_button: bool,
    pub(crate) latched: bool,
    pub(crate) progress: u8,
    pub(crate) kind: Kind,
    pub(crate) label: String,
    /// What a paragraph shows.
    pub(crate) text: Option<Rc<str>>,
    pub(crate) key: Option<Id>,
    pub(crate) padding: u16,
    pub(crate) grow: u8,
    pub(crate) follow_end: bool,
    pub(crate) children: Vec<View>,
    pub(crate) field: Option<Binding<String>>,
    pub(crate) readonly: bool,
    pub(crate) autofocus: bool,
    pub(crate) toolbar: Option<Command>,
    pub(crate) bar: bool,
    pub(crate) click: Option<Box<dyn Fn()>>,
    pub(crate) draw: Option<Draw>,
    pub(crate) key_handler: Option<KeyHandler>,
    pub(crate) clipboard: Option<ClipboardActions>,
    pub(crate) drag: Option<DragActions>,
    pub(crate) drop_text: Option<DropText>,
    pub(crate) rich_handler: Option<RichHandler>,
    pub(crate) text_handler: Option<TextHandler>,
    pub(crate) context_point: Option<Box<dyn Fn(i32, i32)>>,
    pub(crate) point_handler: Option<Box<dyn Fn(i32, i32)>>,
    pub(crate) menu: Option<Menu>,
    pub(crate) actions: Vec<Action>,
    pub(crate) rows: Vec<(Id, String)>,
    pub(crate) selected: Option<Binding<Vec<Id>>>,
    pub(crate) table: Option<Box<TableParts>>,
    pub(crate) tab: Option<Id>,
    pub(crate) share: Option<Binding<u16>>,
    pub(crate) private: bool,
    pub(crate) said: Option<Box<describe::Said>>,
}
/// A title as windowd takes it. A longer one, or one with other characters, is an error there, and
/// then there is no window.
pub(crate) fn caption(mut title: String) -> String {
    use sumi_proto::window::{MAX_TITLE_BYTES, title_char};
    title.retain(title_char);
    title.truncate(title.floor_char_boundary(MAX_TITLE_BYTES));
    title
}
impl View {
    /// On the root view, update the window caption. Omitting this modifier
    /// leaves the previous caption in place. Titles may be visible to desktop
    /// observers. Keep private paths and document contents out of them.
    pub fn window_title(mut self, title: impl Into<String>) -> Self {
        self.window_title = Some(caption(title.into()));
        self
    }

    fn new(kind: Kind) -> Self {
        Self {
            kind,
            checked: false,
            group: 0,
            ticked: None,
            choice: None,
            default_button: false,
            latched: false,
            progress: 0,
            window_title: None,
            label: String::new(),
            text: None,
            key: None,
            padding: 0,
            grow: 0,
            follow_end: false,
            children: vec![],
            field: None,
            readonly: false,
            autofocus: false,
            toolbar: None,
            bar: false,
            click: None,
            draw: None,
            key_handler: None,
            clipboard: None,
            drag: None,
            drop_text: None,
            rich_handler: None,
            text_handler: None,
            context_point: None,
            point_handler: None,
            menu: None,
            actions: vec![],
            rows: vec![],
            selected: None,
            table: None,
            tab: None,
            share: None,
            private: false,
            said: None,
        }
    }
    pub fn default_button(mut self, value: bool) -> Self {
        self.default_button = value;
        self
    }
    pub fn pressed(mut self, value: bool) -> Self {
        self.latched = value;
        self
    }
    /// Tell this element from the others in the same parent. Kami then knows it also at another place
    /// or with another name. Give a key to each row that stands for something, such as the id of an
    /// order: without one, a click that comes just after the row went is for the next row, which is
    /// at its place by then.
    ///
    /// A button that gets another meaning needs another key. A click on "Stop" that becomes "Delete"
    /// under one key while the mouse button is down deletes.
    pub fn key(mut self, id: Id) -> Self {
        self.key = Some(id);
        self
    }
    /// The text on this element, or its name if it shows something else. It may come from outside,
    /// such as the name of a file, and is shown on one line: control characters and marks for the
    /// direction of text become `�`, and more than 1,024 bytes end in `…`. The same goes for the
    /// texts that elements are made with, for the rows of a list and for the names in a menu.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }
    pub fn padding(mut self, n: u16) -> Self {
        self.padding = n;
        self
    }
    pub fn grow(mut self, n: u8) -> Self {
        self.grow = n;
        self
    }
    /// Keep the end of a [`Scroll`] in view while more comes there, as in a conversation or a log. It
    /// does nothing for other views.
    ///
    /// At first the area shows its end, or its start if all of it fits. If the person scrolls up,
    /// what they read stays where it is. As soon as the end is in view again, by the wheel, the bar, a
    /// key or a larger window, the area goes on following it.
    ///
    /// ```
    /// use kami::prelude::*;
    ///
    /// let answer = State::new(String::from("Two orders are not paid:"));
    /// let shown = answer.clone();
    /// let mut scene = Scene::new(move |_| {
    ///     let end = Text::new("The end").key(2);
    ///     Scroll::new((Paragraph::new(shown.get()), end)).follow_end(true).key(1)
    /// });
    /// let end_in_view = |scene: &mut Scene| {
    ///     scene.update(200, 60, 1).unwrap();
    ///     scene.tree().bounds(scene.id(2).unwrap()).unwrap().h > 0
    /// };
    /// for order in 1042..1062 {
    ///     answer.update(|text| *text += &format!("\nOrder {order}"));
    ///     assert!(end_in_view(&mut scene));
    /// }
    /// // The person reads what is above.
    /// scene.wheel(20, 20, -3)?;
    /// answer.update(|text| *text += "\nOrder 1062");
    /// assert!(!end_in_view(&mut scene));
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn follow_end(mut self, yes: bool) -> Self {
        self.follow_end = yes;
        self
    }
    /// Request focus when this control appears or the flag turns on.
    /// Later rebuilds preserve other focused responders.
    pub fn autofocus(mut self, enabled: bool) -> Self {
        self.autofocus = enabled;
        self
    }
    pub fn read_only(mut self, yes: bool) -> Self {
        self.readonly = yes;
        self
    }
    /// Handle a focused key press: the key and the modifiers, see [`keys`](crate::keys), and whether
    /// it is held down and repeats.
    /// Return true to suppress Kami's default key action.
    pub fn on_key(mut self, handler: impl Fn(u16, u16, bool) -> bool + 'static) -> Self {
        self.key_handler = Some(Box::new(handler));
        self
    }
    /// Publish only the selected text and its revision. On successful
    /// cut, remove only if the same selection revision is still current.
    /// Paste uses the committed-text callback.
    pub fn on_clipboard(
        mut self,
        selection: impl Fn() -> Option<(u64, String)> + 'static,
        remove: impl Fn(u64) + 'static,
    ) -> Self {
        self.clipboard = Some(ClipboardActions {
            selection: Box::new(move || {
                selection().map(|(revision, text)| ClipboardSelection {
                    revision,
                    text,
                    rich: None,
                })
            }),
            remove: Box::new(remove),
        });
        self
    }
    /// Offer a validated selection for desktop Copy or Cut. Deletion is
    /// conditional on acknowledgement and a matching current snapshot.
    pub fn on_rich_clipboard(
        mut self,
        selection: impl Fn() -> Option<ClipboardSelection> + 'static,
        remove: impl Fn(u64) + 'static,
    ) -> Self {
        self.clipboard = Some(ClipboardActions {
            selection: Box::new(selection),
            remove: Box::new(remove),
        });
        self
    }
    /// Prefer opaque rich bytes on paste. Validate the entire untrusted
    /// payload before applying it. Return false to decline it. Plain-only
    /// offers go through the ordinary committed-text handler.
    pub fn on_rich_paste(mut self, insert: impl Fn(&[u8]) -> bool + 'static) -> Self {
        self.rich_handler = Some(Box::new(insert));
        self
    }
    /// Receive committed UTF-8 text independently of physical key presses.
    pub fn on_text(self, handler: impl Fn(&str) + 'static) -> Self {
        self.on_text_checked(move |text| {
            handler(text);
            true
        })
    }
    /// Return false if the responder cannot apply the entire insertion.
    /// Clipboard acknowledgement depends on this result.
    pub fn on_text_checked(mut self, handler: impl Fn(&str) -> bool + 'static) -> Self {
        self.text_handler = Some(Box::new(handler));
        self
    }
    /// Receive a primary press in logical coordinates relative to the view.
    pub fn on_point(mut self, handler: impl Fn(i32, i32) + 'static) -> Self {
        self.point_handler = Some(Box::new(handler));
        self
    }
    /// Prepare a drawing's selection on secondary release, before commands
    /// are resolved. Keyboard invocation keeps the current selection.
    pub fn on_context_point(mut self, handler: impl Fn(i32, i32) + 'static) -> Self {
        self.context_point = Some(Box::new(handler));
        self
    }
    /// Enable dragging from a Drawing in the primary window. The pure
    /// selection callback receives local press coordinates and is called
    /// again before removal. Remove only the supplied revision.
    pub fn on_text_drag(
        mut self,
        select: impl Fn(i32, i32) -> Option<DragText> + 'static,
        remove: impl Fn(u64) + 'static,
    ) -> Self {
        self.drag = Some(DragActions {
            select: Box::new(select),
            remove: Box::new(remove),
        });
        self
    }
    /// Attach to the root view of the primary window. This accepts drops
    /// anywhere in its client area, including while another window has
    /// focus. Validate untrusted text and return true only after publication.
    /// For Move, true authorises the source to delete its original selection.
    pub fn on_window_text_drop(
        mut self,
        publish: impl Fn(&str, DragOperation) -> bool + 'static,
    ) -> Self {
        self.drop_text = Some(Box::new(publish));
        self
    }
    pub(crate) fn interactive_canvas(&self) -> bool {
        self.kind == Kind::Canvas
            && (self.clipboard.is_some()
                || self.drag.is_some()
                || self.rich_handler.is_some()
                || self.key_handler.is_some()
                || self.text_handler.is_some()
                || self.context_point.is_some()
                || self.point_handler.is_some())
    }
    pub fn context_menu(mut self, build: impl FnOnce(Menu) -> Menu) -> Self {
        self.menu = Some(build(Menu::default()));
        self
    }
    /// Take a command that a shortcut, a menu or a button of a tool bar gives while the focus is in
    /// this view. `enabled` says whether it can do something now.
    ///
    /// Both get the item that the command is for:
    ///
    /// - from the menu of a list or a table, the row where the menu was opened;
    /// - otherwise in a list the selected row, and in a [`Table`] the selected row that the keys go
    ///   on from, or else the first selected one, as they stand on screen;
    /// - for a [`Tab`] its id, and for anything else `None`.
    ///
    /// More rows can be selected in a table. A command that is for all of them takes them from the
    /// table's own `picked`, which has only rows that are there. When a menu opens on a row that is
    /// selected, the others stay selected.
    pub fn on_command(
        mut self,
        command: Command,
        enabled: impl Fn(Option<Id>) -> bool + 'static,
        invoke: impl Fn(Option<Id>) + 'static,
    ) -> Self {
        self.actions.push(Action {
            command,
            enabled: Box::new(enabled),
            invoke: Box::new(invoke),
        });
        self
    }
    /// Where the app keeps what is selected in a table.
    pub(crate) fn picked(&self) -> Option<&Binding<Picked>> {
        Some(&self.table.as_ref()?.picked)
    }
    /// Where a table keeps the column by which its rows are sorted, so that it can mark it. A click on
    /// the name of a column that [`sorts`](TableColumn::sorts) sets it, and so does Space or Return
    /// when Tab has brought the focus to that name. The same column again turns the order.
    ///
    /// The table never sorts. Do that in [`on_sort`](Self::on_sort). Without either of them no name
    /// can be pressed.
    ///
    /// # Panics
    ///
    /// If this is not a [`Table`].
    #[track_caller]
    pub fn sorted(mut self, by: Binding<Option<Sort>>) -> Self {
        let t = self.parts("sorted");
        t.sort = by.get();
        t.by = Some(by);
        self
    }
    /// Sort the rows of a table, see [`sorted`](Self::sorted), which also says what is set before
    /// this is called. The example of [`Table::new`] has one.
    ///
    /// # Panics
    ///
    /// If this is not a [`Table`].
    #[track_caller]
    pub fn on_sort(mut self, sort: impl Fn(Sort) + 'static) -> Self {
        self.parts("on_sort").on_sort = Some(Box::new(sort));
        self
    }
    /// What Return does on a row of a table, such as opening the file. It gets the row that the keys
    /// go on from, which is always one that is there. That row need not be selected.
    ///
    /// On the name of a column Return sorts, so this is not called then. If the table has an
    /// [`on_key`](Self::on_key) that returns true for Return on a row, that comes first. If each time
    /// your window is made it changes a [`State`] that it shows, this is never called, as the rows
    /// are out of date again at once.
    ///
    /// # Panics
    ///
    /// If this is not a [`Table`].
    #[track_caller]
    pub fn on_open(mut self, open: impl Fn(Id) + 'static) -> Self {
        self.parts("on_open").on_open = Some(Box::new(open));
        self
    }
    /// The parts of a table. In another view a call that is for a table would do nothing, and nobody
    /// would know why.
    #[track_caller]
    fn parts(&mut self, call: &str) -> &mut TableParts {
        match &mut self.table {
            Some(table) => table,
            None => panic!("{call} is only for a Table"),
        }
    }
    pub(crate) fn compatible(&self, old: &Self) -> bool {
        self.kind == old.kind && self.tab == old.tab && same(&self.field, &old.field)
    }
}
pub trait Children {
    fn children(self) -> Vec<View>;
}
impl Children for Vec<View> {
    fn children(self) -> Vec<View> {
        self
    }
}
impl Children for View {
    fn children(self) -> Vec<View> {
        vec![self]
    }
}
macro_rules! tuple {
 (@ty $i:tt)=>{View};
 ($($i:tt),+)=>{impl Children for ($(tuple!(@ty $i),)+){fn children(self)->Vec<View>{vec![$(self.$i),+]}}};
}
tuple!(0);
tuple!(0, 1);
tuple!(0, 1, 2);
tuple!(0, 1, 2, 3);
tuple!(0, 1, 2, 3, 4);
tuple!(0, 1, 2, 3, 4, 5);
macro_rules! container {
    ($(#[$doc:meta])* $name:ident,$kind:expr) => {
        $(#[$doc])*
        pub struct $name;
        impl $name {
            #[allow(clippy::new_ret_no_self)]
            pub fn new(children: impl Children) -> View {
                let mut v = View::new($kind);
                v.children = children.children();
                v.grow(1)
            }
        }
    };
}
container!(MenuBar, Kind::MenuBar);
/// What a table shows and where the app keeps what is selected and how it is sorted.
pub(crate) struct TableParts {
    pub columns: Vec<TableColumn>,
    pub rows: Rc<dyn Rows>,
    pub picked: Binding<Picked>,
    pub by: Option<Binding<Option<Sort>>>,
    /// How it was sorted when this window was made.
    pub sort: Option<Sort>,
    pub on_sort: Option<Box<dyn Fn(Sort)>>,
    pub on_open: Option<Box<dyn Fn(Id)>>,
}
pub struct Table;
#[allow(clippy::new_ret_no_self)]
impl Table {
    /// Rows of texts below a header, of which only those on screen are read. See [`Rows`] for what
    /// an app has to give. It takes the room there is, and scrolls in it.
    ///
    /// A click selects a row. With Ctrl it adds the row or takes it out, and with Shift it selects
    /// all from the last one to this. The keys do the same: Up, Down, Page Up, Page Down, Home and
    /// End move, with Shift they select on the way, and with Ctrl they move without selecting.
    /// Ctrl+Space then adds the row or takes it out. [`Command::SelectAll`] selects all rows, unless
    /// the table has an [`on_command`](View::on_command) of its own for it.
    ///
    /// What is selected is in `picked`, by the keys of the rows. The app can set it too, and the
    /// table then shows the row that the keys go on from. Each table needs a `picked` of its own: two
    /// tables with different rows would clear each other's selection.
    ///
    /// A row that goes, as with a file that is deleted or a filter, is taken out of `picked` as soon
    /// as the table gets its new rows, and it is not selected if it comes back. So what `picked` has
    /// is what a person sees selected. Select a new row together with the change that brings it, and
    /// keep the old rows until you have the new ones, as a table that is empty for a moment loses
    /// what was selected.
    ///
    /// If several rows are selected, a click on one of them leaves only that one when the button goes
    /// up. [`on_open`](View::on_open) is for Return on a row.
    ///
    /// Which columns there are, and in which order, can change at any time. With more than
    /// [`COLUMNS`](crate::table::COLUMNS) of them, or two with the same key, [`Scene::update`]
    /// fails.
    ///
    /// ```
    /// use kami::{prelude::*, table::*};
    /// use std::rc::Rc;
    ///
    /// const CUSTOMER: u64 = 1;
    /// const TOTAL: u64 = 2;
    ///
    /// #[derive(Clone)]
    /// struct Orders {
    ///     version: Version,
    ///     list: Vec<(u64, String, u32)>,
    /// }
    /// impl Rows for Orders {
    ///     fn len(&self) -> usize {
    ///         self.list.len()
    ///     }
    ///     fn version(&self) -> Version {
    ///         self.version
    ///     }
    ///     fn key(&self, at: usize) -> u64 {
    ///         self.list[at].0
    ///     }
    ///     fn row(&self, at: usize) -> RowData {
    ///         let (_, customer, total) = &self.list[at];
    ///         RowData::default().cell(CUSTOMER, customer).cell(TOTAL, format!("€ {total}"))
    ///     }
    /// }
    /// impl Orders {
    ///     /// The same orders, so the version stays.
    ///     fn sort(&mut self, by: Sort) {
    ///         match by.column {
    ///             CUSTOMER => self.list.sort_by(|a, b| a.1.cmp(&b.1)),
    ///             _ => self.list.sort_by_key(|order| order.2),
    ///         }
    ///         if by.down {
    ///             self.list.reverse()
    ///         }
    ///     }
    /// }
    ///
    /// let orders = State::new(Rc::new(Orders {
    ///     version: Version::new(),
    ///     list: vec![(1042, "North Paper".into(), 120), (1043, "Ink & Co".into(), 80)],
    /// }));
    /// let (picked, by) = (State::new(Picked::default()), State::new(None));
    /// let (shown, selection) = (orders.clone(), picked.clone());
    /// let mut scene = Scene::new(move |_| {
    ///     let customer = TableColumn {
    ///         width: 80,
    ///         sorts: true,
    ///         ..TableColumn::new(CUSTOMER, "Customer")
    ///     };
    ///     let total = TableColumn {
    ///         width: 80,
    ///         grow: 0,
    ///         end: true,
    ///         sorts: true,
    ///         ..TableColumn::new(TOTAL, "Total")
    ///     };
    ///     let orders = shown.clone();
    ///     Table::new(vec![customer, total], shown.get(), selection.binding())
    ///         .label("Orders")
    ///         .sorted(by.binding())
    ///         .on_sort(move |by| orders.update(|all| Rc::make_mut(all).sort(by)))
    ///         .autofocus(true)
    /// });
    /// scene.update(300, 200, 1)?;
    /// scene.invoke(Command::SelectAll).unwrap();
    /// assert_eq!(picked.get().keys.len(), 2);
    /// // A click on "Customer".
    /// scene.pointer(20, 5, false, true)?;
    /// scene.pointer(20, 5, false, false)?;
    /// assert_eq!(orders.get().key(0), 1043);
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn new(columns: Vec<TableColumn>, rows: Rc<dyn Rows>, picked: Binding<Picked>) -> View {
        let mut v = View::new(Kind::Table);
        v.table = Some(Box::new(TableParts {
            columns,
            rows,
            picked,
            by: None,
            sort: None,
            on_sort: None,
            on_open: None,
        }));
        v.grow(1)
    }
}
pub struct StatusBar;
#[allow(clippy::new_ret_no_self)]
impl StatusBar {
    /// One line at the bottom of a window that says how things are. Put it last in the `Column` that
    /// has the content. It is as high as a line, and a text in it that grows takes the room there
    /// is.
    ///
    /// ```
    /// use kami::prelude::*;
    ///
    /// let mut scene = Scene::new(|_| {
    ///     let notes = TextEditor::new(State::new(String::new()).binding()).grow(1);
    ///     let status = StatusBar::new((Text::new("3 of 5,000 selected").grow(1), Text::new("Saved")));
    ///     Column::new((notes, status.key(1)))
    /// });
    /// scene.update(300, 200, 1)?;
    /// let bar = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
    /// assert_eq!(bar.y + bar.h as i32, 200);
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn new(children: impl Children) -> View {
        let mut v = View::new(Kind::StatusBar);
        v.children = children.children();
        v
    }
}
impl MenuBar {
    pub fn item(label: impl Into<String>, build: impl FnOnce(Menu) -> Menu) -> View {
        let mut v = Button::menu(label, build);
        v.kind = Kind::MenuItem;
        v
    }
}
pub struct Password;
#[allow(clippy::new_ret_no_self)]
impl Password {
    /// Use a stable key so changing the view cannot reassign a password by position.
    pub fn new(key: Id, label: impl Into<String>) -> View {
        View::new(Kind::Secret).label(label).key(key)
    }
}
pub struct Checkbox;
#[allow(clippy::new_ret_no_self)]
impl Checkbox {
    pub fn new(label: impl Into<String>, state: Binding<bool>) -> View {
        let mut v = View::new(Kind::Checkbox).label(label);
        v.checked = state.get();
        v.ticked = Some(state.clone());
        v.click = Some(Box::new(move || state.set(!state.get())));
        v
    }
}
pub struct Radio;
#[allow(clippy::new_ret_no_self)]
impl Radio {
    /// One answer to a question. The app keeps in `group` which one is chosen. Put the choices of a
    /// question in a [`Row`] or [`Column`] of their own, and give that the question as its
    /// [`label`](View::label). It is not shown, so a person needs a [`Text`] too, but whoever hears
    /// the window then knows what the choices are for.
    ///
    /// ```
    /// use kami::prelude::*;
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let print_on = State::new(1);
    /// let mut scene = Scene::new(move |_| {
    ///     let choice = |name, id| Radio::new(name, id, print_on.binding());
    ///     let choices = Row::new((choice("Paper", 1), choice("Card", 2))).grow(0);
    ///     Column::new((Text::new("Print on"), choices.label("Print on")))
    /// });
    /// scene.update(400, 300, 1)?;
    /// assert_eq!(
    ///     text("Shop", "Order", &scene.describe(window)?).contents,
    ///     "contents:\n  text \"Print on\"\n  group \"Print on\"\n    \
    ///      choice \"Paper\", on\n    choice \"Card\", off\n",
    /// );
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn new(label: impl Into<String>, choice: Id, group: Binding<Id>) -> View {
        let mut v = View::new(Kind::Radio).label(label);
        v.checked = group.get() == choice;
        v.group = group.address();
        v.choice = Some(group.clone());
        v.click = Some(Box::new(move || group.set(choice)));
        v
    }
}
pub struct Progress;
#[allow(clippy::new_ret_no_self)]
impl Progress {
    pub fn new(percent: u8) -> View {
        let mut v = View::new(Kind::Progress);
        v.progress = percent;
        v
    }
}
container!(Column, Kind::Column);
container!(Row, Kind::Row);
container!(Scroll, Kind::Scroll);
container!(Split, Kind::Split(500));
impl Split {
    /// As `new`, but the app keeps how the room is divided, in thousandths for the first part.
    /// It changes while the divider is dragged, and setting it moves the divider.
    /// `new` starts with halves, and remembers where the divider was dragged to.
    pub fn at(children: impl Children, share: Binding<u16>) -> View {
        // The kind stays the same for each share, as the elements are matched by it.
        let mut v = Self::new(children);
        v.share = Some(share);
        v
    }
}
container!(
    /// A question, or a task of its own, that has to be finished before the rest of the window can
    /// be used. As long as it is in the window, all input is for what is in it: no click, key,
    /// shortcut, wheel or dropped text gets behind it, and commands are not looked for there. Of
    /// several dialogs that is so for the last one in the window. The focus goes to the first
    /// element in it that takes it, or to one with [`autofocus`](View::autofocus), and afterwards
    /// back to where it was.
    ///
    /// While it is open the app gets no other document either, see
    /// [`on_document`](crate::App::on_document). Super+S still calls
    /// [`on_export`](crate::App::on_export), so that an app can save as an answer to its own
    /// question. If yours should not, return `None` there.
    ///
    /// It has no key of its own that closes it. Leave it out of the window to do that. The
    /// [`label`](View::label) is its name for a reader, and is not shown.
    ///
    /// ```
    /// use kami::{keys, prelude::*};
    ///
    /// let asks = State::new(false);
    /// let open = asks.clone();
    /// let mut scene = Scene::new(move |_| {
    ///     let (yes, no) = (open.clone(), open.clone());
    ///     let mut all = vec![Button::new("Delete", move || yes.set(true)).key(1)];
    ///     if open.get() {
    ///         let keep = Button::new("Keep", move || no.set(false)).key(2);
    ///         all.push(Dialog::new((Text::new("Delete order 1042?"), keep)).label("Delete"))
    ///     }
    ///     Column::new(all)
    /// });
    /// scene.update(300, 200, 1)?;
    /// scene.focus(scene.id(1).unwrap())?;
    /// scene.key(keys::RETURN, 0, false);
    /// scene.update(300, 200, 1)?;
    /// assert_eq!(scene.focused(), scene.id(2));
    /// scene.key(keys::RETURN, 0, false);
    /// scene.update(300, 200, 1)?;
    /// assert_eq!(scene.focused(), scene.id(1));
    /// # Ok::<(), kami::Error>(())
    /// ```
    Dialog,
    Kind::Dialog
);
pub struct Text;
pub struct Paragraph;
pub struct TextEditor;
pub struct Button;
pub struct Drawing;
pub struct FileTree;
pub struct Tab;
#[allow(clippy::new_ret_no_self)]
impl Text {
    /// A text on one line with the colour of a status.
    pub fn status(label: impl Into<String>, status: Status) -> View {
        View::new(Kind::Status(status)).label(label)
    }
    /// A text on one line. What has no room is cut off, so use a [`Paragraph`] for one that may be
    /// longer.
    pub fn new(text: impl Into<String>) -> View {
        View::new(Kind::Label).label(text)
    }
}
#[allow(clippy::new_ret_no_self)]
impl Paragraph {
    /// A text of any length, in lines that are as wide as its place. It is as high as its lines need,
    /// so put a longer one in a [`Scroll`]. In a [`Row`] it gets the width that the others leave, also
    /// if it stands in a [`Column`] there. For a few words on one line there is [`Text`].
    ///
    /// The lines end at spaces, after the hyphen inside a word, and between Chinese, Japanese and
    /// Korean letters. A web address or a path stays on one line if it has room there, and else goes on
    /// in the next one after a sign such as `/`. Any other word is broken only if it is wider than a
    /// whole line. A line break in the text ends a line too.
    ///
    /// The text may come from outside, such as an answer or a file: control characters and marks for
    /// the direction of text show as `�`, and of more than 256 KiB the end is left out, with a line `…`
    /// in its place. The [`label`](View::label) is its name for a reader, and is not shown.
    ///
    /// If the text gets longer at its end, only its last lines are worked out again. An `Rc<str>`
    /// that the app keeps is not copied for each window. The `Scroll` can
    /// [follow the end](View::follow_end).
    ///
    /// Whoever reads the window gets the lines that are in view, and how much more there is. Of lines
    /// that are cut off at a side, as in a row that is too narrow, it is only the letters in view,
    /// with a sign, `…`, where the others are missing. One also stands in front for the lines above.
    ///
    /// ```
    /// use kami::prelude::*;
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    ///
    /// let answer = State::new(String::from("Two orders are not paid:\n"));
    /// let shown = answer.clone();
    /// let mut scene = Scene::new(move |_| {
    ///     Scroll::new(Paragraph::new(shown.get()).label("Answer").key(1))
    /// });
    /// scene.update(200, 100, 1)?;
    /// let high = |scene: &Scene| scene.tree().bounds(scene.id(1).unwrap()).unwrap().h;
    /// let one_line = high(&scene);
    /// // The rest comes later, and is wider than the window.
    /// answer.update(|text| text.push_str("1042 from North Paper and 1043 from Studio Ink."));
    /// scene.update(200, 100, 1)?;
    /// assert_eq!(high(&scene), 3 * one_line);
    /// assert!(text("Shop", "Orders", &scene.describe(window)?).contents.contains(
    ///     r#"text "Answer": "Two orders are not paid:\u{a}1042 from North"#
    /// ));
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn new(text: impl Into<Rc<str>>) -> View {
        let mut v = View::new(Kind::Paragraph);
        v.text = Some(text.into());
        v
    }
}
#[allow(clippy::new_ret_no_self)]
impl TextEditor {
    pub fn new(text: Binding<String>) -> View {
        let mut v = View::new(Kind::Field);
        v.field = Some(text);
        v.context_menu(Menu::standard_editing)
    }
}
#[allow(clippy::new_ret_no_self)]
impl Button {
    /// Resolve against the current responder without taking editor focus.
    pub fn command(command: Command) -> View {
        let mut v = View::new(Kind::Button);
        v.toolbar = Some(command);
        v
    }
    pub fn menu(label: impl Into<String>, build: impl FnOnce(Menu) -> Menu) -> View {
        let mut v = View::new(Kind::Button).label(label).context_menu(build);
        v.bar = true;
        v
    }

    pub fn new(label: impl Into<String>, action: impl Fn() + 'static) -> View {
        let mut v = View::new(Kind::Button);
        v.click = Some(Box::new(action));
        v.label(label)
    }
}
#[allow(clippy::new_ret_no_self)]
impl Drawing {
    pub fn new(label: impl Into<String>, paint: impl Fn(Rect, &mut Canvas<'_>) + 'static) -> View {
        let mut v = View::new(Kind::Canvas);
        v.draw = Some(Box::new(paint));
        v.label(label).grow(1)
    }
}
#[allow(clippy::new_ret_no_self)]
impl FileTree {
    /// A row keeps its id as long as it stands for the same content, also when the rows are read
    /// again. So the list follows a row that is on screen when others come or go above it, or when
    /// the app sorts them. A list whose rows all get new ids starts at the top, as another folder
    /// should.
    pub fn new(rows: Vec<(Id, String)>, selected: Binding<Vec<Id>>) -> View {
        let mut v = View::new(Kind::List);
        v.rows = rows;
        v.selected = Some(selected);
        v.grow(1).context_menu(|m| {
            m.command(Command::Open)
                .command(Command::Custom("kami.copy-path".into()))
        })
    }
}
#[allow(clippy::new_ret_no_self)]
impl Tab {
    /// The name of a page, which opens the page. `active` has the number of the open one, and that
    /// tab looks open and is described as `selected`. The app puts the page below the tabs itself.
    ///
    /// It has no menu. For a document that can be saved and closed, give it one with
    /// `.context_menu(Menu::standard_document)`, and take the commands with
    /// [`on_command`](View::on_command).
    ///
    /// ```
    /// use kami::prelude::*;
    ///
    /// let page = State::new(1);
    /// let open = page.clone();
    /// let mut scene = Scene::new(move |_| {
    ///     let tab = |id, name| Tab::new(id, name, open.binding());
    ///     let text = if open.get() == 1 { "5 orders" } else { "2 customers" };
    ///     let tabs = Row::new((tab(1, "Orders"), tab(2, "Customers"))).grow(0);
    ///     Column::new((tabs, Text::new(text).grow(1)))
    /// });
    /// scene.update(300, 200, 1)?;
    /// let tab = scene.id(2).unwrap();
    /// scene.focus(tab)?;
    /// scene.key(kami::keys::SPACE, 0, false);
    /// assert_eq!(page.get(), 2);
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn new(id: Id, title: impl Into<String>, active: Binding<Id>) -> View {
        let open = active.get() == id;
        let choice = Some(active.clone());
        let mut v = Button::new(title, move || active.set(id));
        v.choice = choice;
        v.tab = Some(id);
        v.checked = open;
        v.key(id)
    }
}
