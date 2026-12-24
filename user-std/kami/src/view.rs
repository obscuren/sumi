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
    pub(crate) default_button: bool,
    pub(crate) latched: bool,
    pub(crate) progress: u8,
    pub(crate) kind: Kind,
    pub(crate) label: String,
    pub(crate) key: Option<Id>,
    pub(crate) padding: u16,
    pub(crate) grow: u8,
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
            default_button: false,
            latched: false,
            progress: 0,
            window_title: None,
            label: String::new(),
            key: None,
            padding: 0,
            grow: 0,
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
    /// Handle a focused key press (HID code, modifiers, repeat).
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
        v.click = Some(Box::new(move || state.set(!state.get())));
        v
    }
}
pub struct Radio;
#[allow(clippy::new_ret_no_self)]
impl Radio {
    pub fn new(label: impl Into<String>, choice: Id, group: Binding<Id>) -> View {
        let mut v = View::new(Kind::Radio).label(label);
        v.checked = group.get() == choice;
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
    /// use kami::prelude::*;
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
    /// scene.key(0x28, 0, false); // Return
    /// scene.update(300, 200, 1)?;
    /// assert_eq!(scene.focused(), scene.id(2));
    /// scene.key(0x28, 0, false);
    /// scene.update(300, 200, 1)?;
    /// assert_eq!(scene.focused(), scene.id(1));
    /// # Ok::<(), kami::Error>(())
    /// ```
    Dialog,
    Kind::Dialog
);
pub struct Text;
pub struct TextEditor;
pub struct Button;
pub struct Drawing;
pub struct FileTree;
pub struct Tab;
#[allow(clippy::new_ret_no_self)]
impl Text {
    pub fn status(label: impl Into<String>, status: Status) -> View {
        View::new(Kind::Status(status)).label(label)
    }
    pub fn new(text: impl Into<String>) -> View {
        View::new(Kind::Label).label(text)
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
    /// again. A list whose rows all get new ids starts at the top, as another folder should.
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
    pub fn new(id: Id, title: impl Into<String>, active: Binding<Id>) -> View {
        let open = active.get() == id;
        let mut v = Button::new(title, move || active.set(id));
        v.tab = Some(id);
        v.checked = open;
        v.key(id).context_menu(|m| {
            m.command(Command::Save)
                .command(Command::Close)
                .command(Command::Custom("kami.close-others".into()))
        })
    }
}
