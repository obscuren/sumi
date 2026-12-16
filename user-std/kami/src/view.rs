use super::*;
type Draw = Box<dyn Fn(Rect, &mut Canvas<'_>)>;
pub(crate) struct Action {
    pub command: Command,
    pub enabled: Box<dyn Fn(Option<Id>) -> bool>,
    pub invoke: Box<dyn Fn(Option<Id>)>,
}
pub struct View {
    pub(crate) kind: Kind,
    pub(crate) label: String,
    pub(crate) key: Option<Id>,
    pub(crate) padding: u16,
    pub(crate) grow: u8,
    pub(crate) children: Vec<View>,
    pub(crate) field: Option<Binding<String>>,
    pub(crate) readonly: bool,
    pub(crate) toolbar: Option<Command>,
    pub(crate) bar: bool,
    pub(crate) click: Option<Box<dyn Fn()>>,
    pub(crate) draw: Option<Draw>,
    pub(crate) menu: Option<Menu>,
    pub(crate) actions: Vec<Action>,
    pub(crate) rows: Vec<(Id, String)>,
    pub(crate) selected: Option<Binding<Vec<Id>>>,
    pub(crate) tab: Option<Id>,
}
impl View {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            label: String::new(),
            key: None,
            padding: 0,
            grow: 0,
            children: vec![],
            field: None,
            readonly: false,
            toolbar: None,
            bar: false,
            click: None,
            draw: None,
            menu: None,
            actions: vec![],
            rows: vec![],
            selected: None,
            tab: None,
        }
    }
    pub fn key(mut self, id: Id) -> Self {
        self.key = Some(id);
        self
    }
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
    pub fn read_only(mut self, yes: bool) -> Self {
        self.readonly = yes;
        self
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
        self.kind == old.kind
            && self.tab == old.tab
            && match (&self.field, &old.field) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            }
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
    ($name:ident,$kind:expr) => {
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
container!(Column, Kind::Column);
container!(Row, Kind::Row);
container!(Scroll, Kind::Scroll);
container!(Split, Kind::Split(500));
container!(Dialog, Kind::Dialog);
pub struct Text;
pub struct TextEditor;
pub struct Button;
pub struct Drawing;
pub struct FileTree;
pub struct Tab;
#[allow(clippy::new_ret_no_self)]
impl Text {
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
        let mut v = Button::new(title, move || active.set(id));
        v.tab = Some(id);
        v.key(id).context_menu(|m| {
            m.command(Command::Save)
                .command(Command::Close)
                .command(Command::Custom("kami.close-others".into()))
        })
    }
}
