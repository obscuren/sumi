mod background;
pub use background::Background;
#[cfg(test)]
mod batches;
#[cfg(any(test, target_os = "sumi"))]
mod drag;
#[cfg(any(test, target_os = "sumi"))]
mod draw;
#[cfg(test)]
mod menu_input;
#[cfg(test)]
mod pointer_input;
use super::*;
use sumi_ui::{Step, semantics::ArgumentKind};

type Observer = Box<dyn FnMut(&sumi::lifecycle::Event<()>)>;

type DocumentHandler =
    Box<dyn Fn(sumi::document::selected::Selected) -> sumi::document::Result<()>>;

#[cfg(any(test, target_os = "sumi"))]
use sumi::action::{Call, Caller};
use sumi::action::{Method, Type, Value};
type ActionHandler = Box<dyn Fn(&[Value]) -> Option<Value>>;
#[derive(Default)]
struct Exports(Vec<(Method, ActionHandler)>);
impl Exports {
    #[cfg(any(test, target_os = "sumi"))]
    fn invoke(&self, caller: Caller, call: &Call) -> Option<Value> {
        let (method, run) = self
            .0
            .iter()
            .find(|(method, _)| method.accepts(caller, call))?;
        // I2 encodes strings in at most 4096 UTF-8 bytes. Reject bad
        // handler output as a failed call without losing the window.
        run(&call.arguments)
            .filter(|v| v.kind() == method.result && !matches!(v,Value::String(s) if s.len()>4096))
    }
}

use sumi::lifecycle::Token;
#[cfg(any(test, target_os = "sumi"))]
use sumi::lifecycle::Vote;
/// Call once on the UI thread, with true to allow or false to cancel.
pub type CloseReply = Box<dyn FnOnce(bool)>;
type CloseHandler = Box<dyn Fn(Token, CloseReply)>;
#[derive(Default)]
struct Closing {
    handler: Option<CloseHandler>,
    #[cfg(any(test, target_os = "sumi"))]
    pending: Option<(Token, Rc<Cell<Vote>>)>,
}

/// A button may request a new view on the next UI turn. Requests
/// coalesce and still require an unconsumed foreground gesture.
#[derive(Clone, Default)]
pub struct WindowRequest(Rc<Cell<bool>>);
impl WindowRequest {
    pub fn open(&self) {
        self.0.set(true);
    }
    #[cfg(any(test, target_os = "sumi"))]
    fn take(&self) -> bool {
        self.0.replace(false)
    }
}
#[test]
fn view_requests_coalesce_and_do_not_replay() {
    let q = WindowRequest::default();
    q.open();
    q.clone().open();
    assert!(q.take());
    assert!(!q.take());
}
#[cfg(any(test, target_os = "sumi"))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TextMode {
    Off,
    Responder,
    Menu,
}

#[cfg(any(test, target_os = "sumi"))]
impl TextMode {
    fn wanted(scene: &Scene) -> Self {
        if scene.popup.is_some() {
            Self::Menu
        } else if scene.focused().is_some_and(|id| {
            matches!(scene.controls.views[&id].kind, Kind::Field | Kind::Secret)
                || scene.controls.views[&id].text_handler.is_some()
        }) {
            Self::Responder
        } else {
            Self::Off
        }
    }

    // Disable first when changing text owners. This clears windowd's
    // pending dead key even when both owners accept committed text.
    fn next(self, wanted: Self) -> Option<Self> {
        (self != wanted).then_some(if self == Self::Off { wanted } else { Self::Off })
    }
}
#[cfg(target_os = "sumi")]
mod auxiliary;
#[cfg(target_os = "sumi")]
struct Extra {
    request: WindowRequest,
    title: String,
    build: Box<dyn Fn(u64) -> Scene>,
}
/// One proposed copy for the protected chooser. The callback reports
/// positive acknowledgement only. On false keep the source and verify
/// the destination before trying again.
pub struct Export {
    pub name: String,
    pub bytes: Vec<u8>,
    pub completed: Box<dyn FnOnce(bool)>,
}
type ExportHandler = Box<dyn Fn() -> Option<Export>>;
pub struct App {
    background: Option<background::Prepare>,
    export: Option<ExportHandler>,
    #[cfg(target_os = "sumi")]
    extra: Option<Extra>,
    exports: Exports,
    document: Option<DocumentHandler>,
    name: String,
    size: (u32, u32),
    closing: Closing,
    observer: Option<Observer>,
    window: Option<(String, Scene)>,
}
impl App {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            #[cfg(target_os = "sumi")]
            extra: None,
            background: None,
            export: None,
            name: name.into(),
            size: (400, 200),
            closing: Closing::default(),
            observer: None,
            exports: Exports::default(),
            document: None,
            window: None,
        }
    }
    /// Observe lifecycle events on the UI thread before Kami applies
    /// its default action. A later registration replaces the previous one.
    pub fn on_event(mut self, observer: impl FnMut(&sumi::lifecycle::Event<()>) + 'static) -> Self {
        self.observer = Some(Box::new(observer));
        self
    }
    /// Request the initial content size within the ordinary window bounds.
    /// The window manager can reduce it further to fit the display.
    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.size = (width.clamp(160, 800), height.clamp(100, 600));
        self
    }
    /// Return false to cancel a close, quit, or session termination request.
    pub fn can_close(self, check: impl Fn() -> bool + 'static) -> Self {
        self.on_close(move |_, reply| reply(check()))
    }
    /// Replaces any previous close handler. Keep the reply until the user
    /// decides. A session Allow only prepares: keep edits frozen until
    /// WillClose or TerminationCancelled. Late replies have no effect.
    /// Dropping the reply without calling it cancels the request.
    pub fn on_close(mut self, handler: impl Fn(Token, CloseReply) + 'static) -> Self {
        self.closing.handler = Some(Box::new(handler));
        self
    }
    /// Handle one broker-selected file on the UI thread, before the first
    /// paint on a cold open. Return an error to reject the request. While a [`Dialog`] is open no
    /// file comes: Super+O does nothing, and a file from the desktop is refused.
    pub fn on_document(
        mut self,
        handler: impl Fn(sumi::document::selected::Selected) -> sumi::document::Result<()> + 'static,
    ) -> Self {
        self.document = Some(Box::new(handler));
        self
    }
    /// Take one pending operation on the UI thread between event batches.
    /// Return None when idle. While work runs the loop continues to serve
    /// input without calling prepare. Update reactive state in the completion
    /// to refresh views. A later registration replaces the previous one.
    pub fn on_background(mut self, prepare: impl Fn() -> Option<Background> + 'static) -> Self {
        self.background = Some(Box::new(prepare));
        self
    }
    /// Super+S requests a copy of the active document under a proposed
    /// leaf in the user's documents directory. The desktop asks first.
    pub fn on_export(mut self, prepare: impl Fn() -> Option<Export> + 'static) -> Self {
        self.export = Some(Box::new(prepare));
        self
    }
    /// Expose a scalar action explicitly declared in app.toml. Local commands
    /// remain private. Returning None declines an invocation.
    pub fn export(
        mut self,
        method: Method,
        handler: impl Fn(&[Value]) -> Option<Value> + 'static,
    ) -> std::result::Result<Self, Reject> {
        if !method.valid()
            || method.result == Type::Document
            || method.arguments.contains(&Type::Document)
            || self.exports.0.len() >= sumi::action::MAX_METHODS
            || self.exports.0.iter().any(|(m, _)| m.name == method.name)
        {
            return Err(Reject::Invalid);
        }
        self.exports.0.push((method, Box::new(handler)));
        Ok(self)
    }
    /// Install a factory for additional independent views. The primary
    /// scene owns application lifetime and the close decision for shared
    /// documents. Closing an extra view destroys only that view.
    /// The factory gets a view slot (2 or 3) reused only after close.
    pub fn additional_window(
        self,
        request: WindowRequest,
        title: impl Into<String>,
        build: impl Fn(u64) -> Scene + 'static,
    ) -> Self {
        #[cfg(target_os = "sumi")]
        {
            Self {
                extra: Some(Extra {
                    request,
                    title: view::caption(title.into()),
                    build: Box::new(build),
                }),
                ..self
            }
        }
        #[cfg(not(target_os = "sumi"))]
        {
            let _ = (request, title, build);
            self
        }
    }
    pub fn window(
        mut self,
        title: impl Into<String>,
        build: impl Fn(&Environment) -> View + 'static,
    ) -> Self {
        self.window = Some((view::caption(title.into()), Scene::new(build)));
        self
    }
    /// Register an application command before the first view evaluation. One that is
    /// [`exported`](Spec::exported) needs its method before: [`export`](Self::export) that first.
    /// It is [`Reject::Invalid`] if there is no such method, if the command names another number
    /// of arguments, or if another command already stands for that method.
    ///
    /// ```
    /// use kami::{Effect, Schema, Spec, prelude::*};
    /// # use kami::semantics::{Surface, text};
    /// use sumi::action::{Caller, Method, Type};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let paid = Command::Custom("shop.paid".into());
    /// let method = Method {
    ///     name: "paid".into(),
    ///     arguments: vec![],
    ///     result: Type::Unit,
    ///     policy: Caller::Private,
    /// };
    /// let spec = Spec::new(paid, "Mark as paid", Schema::None)?
    ///     .explain("Marks the open order as paid.", Effect::Changes, true)?
    ///     .exported("paid")?;
    /// let mut app = App::new("Shop")
    ///     .export(method, |_| None)?
    ///     .window("Order", |_| Text::new("Order 1042"))
    ///     .command(spec)?;
    /// let scene = app.scene().unwrap();
    /// scene.update(400, 300, 1).unwrap();
    /// assert_eq!(
    ///     text("Shop", "Order", &scene.describe(window).unwrap()).head,
    ///     "window \"Order\" of app \"Shop\"\nselected: nothing\ncommands:\n  \
    ///      \"paid\" \"Mark as paid\": changes, can be undone. \"Marks the open order as paid.\"\n",
    /// );
    /// # Ok::<(), kami::Reject>(())
    /// ```
    pub fn command(mut self, spec: Spec) -> std::result::Result<Self, Reject> {
        let (_, scene) = self.window.as_mut().ok_or(Reject::Invalid)?;
        let Some(action) = spec.action() else {
            scene.register(spec)?;
            return Ok(self);
        };
        let mut methods = self.exports.0.iter().map(|(method, _)| method);
        let method = methods.find(|m| m.name == action).ok_or(Reject::Invalid)?;
        let kinds = method.arguments.iter().map(|kind| match kind {
            Type::String => Ok(ArgumentKind::Text),
            Type::Integer => Ok(ArgumentKind::Number),
            Type::Boolean => Ok(ArgumentKind::Flag),
            _ => Err(Reject::Invalid),
        });
        scene.register_exported(spec, kinds.collect::<std::result::Result<_, _>>()?)?;
        Ok(self)
    }
    /// The main window with its commands, for the app's own tests. They run without a desktop.
    pub fn scene(&mut self) -> Option<&mut Scene> {
        self.window.as_mut().map(|(_, scene)| scene)
    }
    /// The title that the main window opens with. The name of the app stands for an empty one.
    fn title(&self) -> String {
        let title = self.window.as_ref().map(|(title, _)| title.clone());
        title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| view::caption(self.name.clone()))
    }
    pub fn run(self) -> Result<()> {
        let title = self.title();
        let (_, scene) = self.window.ok_or(Error::NoWindow)?;
        #[cfg(target_os = "sumi")]
        {
            run(
                &title,
                scene,
                self.observer,
                self.size,
                self.closing,
                self.document,
                (self.exports, self.extra, self.export, self.background),
            )
        }
        #[cfg(not(target_os = "sumi"))]
        {
            let _ = (title, scene);
            Err(Error::Host)
        }
    }
}

impl Scene {
    /// Deliver only committed text to the focused responder.
    pub fn commit_text(&mut self, text: &str) {
        self.insert_text(text);
    }
    fn insert_text(&mut self, text: &str) -> bool {
        if self.closed || self.popup.is_some() {
            return false;
        }
        if self.renew_to_type(|v| v.text_handler.is_some()).is_err() {
            return false;
        }
        let Some(view) = self.focused().and_then(|id| self.controls.views.get(&id)) else {
            return false;
        };
        if view.readonly {
            return false;
        }
        if let Some(handler) = &view.text_handler {
            self.redraw = true;
            handler(text)
        } else {
            self.edit(Edit::Insert(text)).is_ok()
        }
    }
    pub fn key(&mut self, code: u16, modifiers: u16, repeat: bool) {
        use keys::*;
        if self.closed {
            return;
        }
        let (shift, ctrl) = (modifiers & SHIFT != 0, modifiers & CTRL != 0);
        let edit = match code {
            BACKSPACE => Some(Edit::Backspace),
            DELETE => Some(Edit::Delete),
            LEFT => Some(Edit::Move(Direction::Left, shift)),
            RIGHT => Some(Edit::Move(Direction::Right, shift)),
            HOME => Some(Edit::Move(Direction::Home, shift)),
            END => Some(Edit::Move(Direction::End, shift)),
            _ => None,
        };
        let ready = if edit.is_some() {
            self.renew_to_type(|v| v.key_handler.is_some())
        } else {
            self.renew()
        };
        if ready.is_err() {
            return;
        }
        if self.popup.is_some() {
            let key = match code {
                UP => MenuKey::Up,
                DOWN => MenuKey::Down,
                LEFT => MenuKey::Left,
                RIGHT => MenuKey::Right,
                HOME => MenuKey::Home,
                END => MenuKey::End,
                RETURN if !repeat => MenuKey::Enter,
                ESCAPE if !repeat => MenuKey::Escape,
                4..=29 if modifiers & !SHIFT == 0 => MenuKey::Type((b'a' + code as u8 - 4) as char),
                _ => return,
            };
            let _ = self.menu_key(key);
            return;
        }
        if code == MENU || code == F10 && shift {
            if !repeat {
                self.keyboard_menu();
            }
            return;
        }
        // The handler of a table is for its rows. On a name these keys sort, whatever they do there.
        if matches!(code, RETURN | SPACE)
            && self.tree.focused_column().is_some()
            && self.table_key(code, modifiers, repeat)
        {
            return;
        }
        let mut here = true;
        if let Some(id) = self.focused()
            && let Some(handler) = &self.controls.views[&id].key_handler
        {
            let on = self.element(id);
            if handler(code, modifiers, repeat) {
                self.redraw = true;
                return;
            }
            // It can have changed the window all the same. The key is for the rows that are left then,
            // but not for another element.
            if self.dirty.get() {
                if self.renew().is_err() {
                    return;
                }
                here = self.focused() == Some(id)
                    && on.is_some_and(|on| {
                        // Return must not press the next button, which has moved up.
                        let pressed = self.controls.views[&id].click.is_some();
                        self.there(&if pressed { on } else { on.unnamed() })
                    })
            }
        }
        // Ctrl with an arrow is no shortcut there.
        if here && self.table_key(code, modifiers, repeat) {
            return;
        }
        if ctrl {
            if !repeat {
                let _ = self.shortcut(Shortcut {
                    key: code,
                    modifiers,
                });
            }
            return;
        }
        if !here {
            return;
        }
        let focus = self.focused().map(|id| (id, self.controls.views[&id].kind));
        match (code, focus) {
            (TAB, _) => {
                self.tree.traverse(shift);
            }
            (LEFT | RIGHT | HOME | END, Some((id, Kind::Split(_)))) => {
                self.tree.step_split(match code {
                    LEFT => Direction::Left,
                    RIGHT => Direction::Right,
                    HOME => Direction::Home,
                    _ => Direction::End,
                });
                self.store_share(id)
            }
            (PAGE_UP, _) => drop(self.tree.step(Step::Pages(-1))),
            (PAGE_DOWN, _) => drop(self.tree.step(Step::Pages(1))),
            // Fields, lists and menus have a use of their own for the others.
            (HOME | END | DOWN | UP, Some((_, kind)))
                if !matches!(kind, Kind::Field | Kind::Secret | Kind::List | Kind::Menu) =>
            {
                self.tree.step(match code {
                    HOME => Step::Home,
                    END => Step::End,
                    DOWN => Step::Lines(1),
                    _ => Step::Lines(-1),
                });
            }
            (RETURN | SPACE, Some((id, kind))) if !repeat => {
                if kind == Kind::MenuItem {
                    self.keyboard_menu();
                } else if let Some(action) = &self.controls.views[&id].click {
                    action()
                }
            }
            (UP | DOWN, _) => {
                if let Some(id) = self.focused()
                    && let Some(row) = self.tree.choose(code == UP)
                    && let Some(selection) = &self.controls.views[&id].selected
                {
                    selection.set(vec![row])
                }
            }
            _ => {
                if let Some(edit) = edit {
                    let _ = self.edit(edit);
                }
            }
        }
    }
}
#[cfg(any(test, target_os = "sumi"))]
fn next_event(
    app: &mut sumi::lifecycle::Dispatcher<()>,
    observer: &mut Option<Observer>,
    closing: &mut Closing,
) -> Option<sumi::lifecycle::Event<()>> {
    // Only the runtime and the single-use UI reply own the response.
    fn vote(response: &Rc<Cell<Vote>>) -> Vote {
        match response.get() {
            Vote::Defer if Rc::strong_count(response) == 1 => Vote::Cancel,
            other => other,
        }
    }
    if let Some((token, response)) = &closing.pending
        && vote(response) != Vote::Defer
    {
        app.decide(*token, vote(response));
        closing.pending = None;
    }
    let event = app.poll()?;
    if let Some(observe) = observer {
        observe(&event);
    }
    use sumi::lifecycle::Event;
    match &event {
        Event::ShouldClose(token) | Event::ShouldTerminate(token) if closing.handler.is_some() => {
            let response = Rc::new(Cell::new(Vote::Defer));
            let out = response.clone();
            closing.handler.as_ref().unwrap()(
                *token,
                Box::new(move |allow| {
                    out.set(if allow { Vote::Allow } else { Vote::Cancel });
                }),
            );
            let initial = vote(&response);
            if app.decide(*token, initial) && initial == Vote::Defer {
                closing.pending = Some((*token, response));
            }
        }
        Event::TerminationCancelled(attempt) => {
            if closing
                .pending
                .as_ref()
                .is_some_and(|(t, _)| t.termination().is_some_and(|(_, a)| a == *attempt))
            {
                closing.pending = None;
            }
        }
        _ => app.default_action(&event),
    }
    Some(event)
}

#[test]
fn size_is_bounded_for_initial_window_creation() {
    assert_eq!(App::new("Editor").size, (400, 200));
    assert_eq!(App::new("Editor").size(0, u32::MAX).size, (160, 600));
    assert_eq!(App::new("Editor").size(u32::MAX, 0).size, (800, 100));
}

#[test]
fn dirty_window_vetoes_close_quit_and_logout_until_saved() {
    use sumi::{
        Instance, Intent,
        lifecycle::{Dispatcher, Event::*, Launch},
    };
    use sumi_proto::app::termination::{Attempt, Message, Reason, Step};
    let instance = Instance {
        session: 1,
        serial: 3,
    };
    let mut app = Dispatcher::new(Launch {
        reason: Intent::Launch,
        instance: Some(instance),
        window: 4,
        generation: 1,
    });
    let dirty = Rc::new(Cell::new(true));
    let state = dirty.clone();
    let mut ui = App::new("Editor").can_close(move || !state.get());
    let mut poll = |app: &mut Dispatcher<()>| next_event(app, &mut None, &mut ui.closing);
    while poll(&mut app).is_some() {}
    app.opened();
    assert!(matches!(poll(&mut app), Some(DidOpen(4))));
    app.close();
    assert!(matches!(poll(&mut app), Some(ShouldClose(_))));
    assert!(poll(&mut app).is_none());
    app.quit();
    assert!(matches!(poll(&mut app), Some(ShouldTerminate(_))));
    assert!(poll(&mut app).is_none());
    let request = Message {
        instance,
        attempt: Attempt {
            session: 1,
            number: 1,
        },
        step: Step::Prepare(Reason::Logout),
    };
    assert!(app.session_message(request));
    assert!(matches!(poll(&mut app), Some(ShouldTerminate(_))));
    assert_eq!(app.take_vote().unwrap().step, Step::Cancel);
    assert!(app.session_message(Message {
        step: Step::Abort,
        ..request
    }));
    assert!(matches!(poll(&mut app), Some(TerminationCancelled(_))));
    assert_eq!(app.main_window(), Some(4));
    dirty.set(false);
    app.close();
    assert!(matches!(poll(&mut app), Some(ShouldClose(_))));
    assert!(matches!(poll(&mut app), Some(WillClose)));
}

#[test]
fn observer_sees_the_complete_window_close_sequence() {
    use sumi::{
        Intent,
        lifecycle::{Dispatcher, Event::*, Launch},
    };
    let trace = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = trace.clone();
    let mut observer = App::new("Trace")
        .on_event(move |e| {
            log.borrow_mut().push(match e {
                WillFinishLaunching(_) => 1,
                DidFinishLaunching(_) => 2,
                Ready => 3,
                DidOpen(_) => 4,
                ShouldClose(_) => 7,
                WillClose => 8,
                DidClose(_) => 9,
                LastWindowClosed => 10,
                ShouldTerminate(_) => 11,
                WillTerminate => 12,
                _ => return,
            })
        })
        .observer;
    let mut app = Dispatcher::new(Launch {
        reason: Intent::Launch,
        instance: Some(sumi::Instance {
            session: 1,
            serial: 2,
        }),
        window: 3,
        generation: 1,
    });
    while let Some(event) = next_event(&mut app, &mut observer, &mut Closing::default()) {
        match event {
            Ready => app.opened(),
            DidOpen(_) => app.close(),
            WillClose => app.destroyed(),
            _ => (),
        }
    }
    assert!(app.ended());
    assert_eq!(&*trace.borrow(), &[1, 2, 3, 4, 7, 8, 9, 10, 11, 12]);
}

// A plain launch of a document app is delivered as New. The initial
// scene already owns that untitled document. Never claim a later New
// without a document factory, or create a blank tab for an explicit open.
#[cfg(any(test, target_os = "sumi"))]
fn handlers(documents: bool) -> u16 {
    use sumi::Intent;
    let base = Intent::Launch.bit() | Intent::Reopen.bit() | Intent::Quit.bit();
    if documents {
        base | Intent::Documents.bit() | Intent::New.bit()
    } else {
        base
    }
}

#[test]
fn document_launcher_advertises_the_initial_untitled_request() {
    use sumi::Intent;
    assert_ne!(handlers(true) & Intent::New.bit(), 0);
    assert_ne!(handlers(true) & Intent::Documents.bit(), 0);
    assert_eq!(handlers(true) & Intent::OLD_DOCUMENTS, 0);
    assert_eq!(
        handlers(false) & (Intent::New.bit() | Intent::Documents.bit()),
        0
    );
}

#[cfg(any(test, target_os = "sumi"))]
fn activate(app: &mut sumi::lifecycle::Dispatcher<()>, intent: sumi::Intent) -> sumi::Reply {
    use sumi::{Intent, Reply};
    match intent {
        Intent::Launch | Intent::Reopen => Reply::Handled,
        Intent::Quit => {
            app.quit();
            Reply::Handled
        }
        _ => Reply::Unsupported,
    }
}

#[test]
fn activation_keeps_one_window_until_quit() {
    use sumi::{
        Instance, Intent, Reply,
        lifecycle::{Dispatcher, Event, Launch},
    };
    let mut app = Dispatcher::new(Launch {
        reason: Intent::Launch,
        instance: Some(Instance {
            session: 1,
            serial: 2,
        }),
        window: 3,
        generation: 1,
    });
    while let Some(event) = app.poll() {
        app.default_action(&event);
    }
    app.opened();
    assert_eq!(activate(&mut app, Intent::Launch), Reply::Handled);
    assert_eq!(activate(&mut app, Intent::Reopen), Reply::Handled);
    assert_eq!(activate(&mut app, Intent::Documents), Reply::Unsupported);
    assert!(matches!(app.poll(), Some(Event::DidOpen(3))));
    assert!(app.poll().is_none());
    assert_eq!(activate(&mut app, Intent::Quit), Reply::Handled);
    let mut closed = false;
    while let Some(event) = app.poll() {
        app.default_action(&event);
        if matches!(event, Event::WillClose) {
            assert!(!closed);
            closed = true;
            app.destroyed();
        }
    }
    assert!(closed && app.ended());
}

#[cfg(any(test, target_os = "sumi"))]
impl Scene {
    /// Whether the app may get another document now. Not while a dialog is open, as what it asks is
    /// about the one that is there. The input before this can have opened or closed one, so this
    /// makes the window that is due.
    fn takes_document(&mut self) -> bool {
        self.renew().is_ok() && self.controls.dialog.is_none()
    }
    /// `read` reads a file and hands it to the app. It is not called while the app takes none.
    /// Returns whether the app has the file.
    fn hand_over(&mut self, read: impl FnOnce() -> Option<()>) -> bool {
        self.takes_document() && read().is_some()
    }
}
#[cfg(any(test, target_os = "sumi"))]
struct Responder {
    id: Id,
    // A rebuild can replace handlers while preserving key and focus.
    bindings: Rc<Cell<bool>>,
    generation: Work,
    revision: Option<u64>,
    selection: String,
    rich: Option<Vec<u8>>,
    prefer_rich: bool,
}

#[cfg(any(test, target_os = "sumi"))]
impl Responder {
    fn new(scene: &Scene, paste: bool, cut: bool) -> Option<Self> {
        let id = scene.focused()?;
        let view = scene.controls.views.get(&id)?;
        if scene.closed
            || scene.popup.is_some()
            || scene.dirty.get()
            || ((paste || cut) && view.readonly)
            || (cut && view.field.is_some() && !scene.may_cut(id))
        {
            return None;
        }
        let (revision, selection, rich) = if paste {
            if view.text_handler.is_none() && view.field.is_none() && view.rich_handler.is_none() {
                return None;
            }
            (None, String::new(), None)
        } else if let Some(actions) = &view.clipboard {
            let snapshot = (actions.selection)()?;
            (Some(snapshot.revision), snapshot.text, snapshot.rich)
        } else {
            (None, scene.selection(id)?.to_owned(), None)
        };
        Some(Self {
            id,
            generation: scene.work(),
            bindings: scene.dirty.clone(),
            revision,
            selection,
            rich,
            prefer_rich: paste && view.rich_handler.is_some(),
        })
    }
    fn current(&self, scene: &Scene) -> bool {
        !scene.closed
            && !scene.dirty.get()
            && scene.popup.is_none()
            && Rc::ptr_eq(&self.bindings, &scene.dirty)
            && scene.focused() == Some(self.id)
            && Arc::ptr_eq(&self.generation.0, &scene.generation)
    }
    fn cut(&self, scene: &mut Scene) {
        if !self.current(scene) {
            return;
        }
        let view = &scene.controls.views[&self.id];
        if view.readonly {
            return;
        }
        if let Some(revision) = self.revision {
            if let Some(actions) = &view.clipboard
                && (actions.selection)().is_some_and(|s| {
                    s.revision == revision && s.text == self.selection && s.rich == self.rich
                })
            {
                (actions.remove)(revision);
                scene.redraw = true;
            }
        } else if scene.selection(self.id) == Some(&self.selection) {
            let _ = scene.edit(Edit::Delete);
        }
    }
    fn insert(&self, scene: &mut Scene, data: sumi::clipboard::Content<'_>) -> bool {
        use sumi::clipboard::Content;
        match data {
            Content::Text(text) => self.paste(scene, text),
            Content::Rich(bytes) => {
                if !self.prefer_rich || !self.current(scene) {
                    return false;
                }
                let view = &scene.controls.views[&self.id];
                let accepted =
                    !view.readonly && view.rich_handler.as_ref().is_some_and(|f| f(bytes));
                scene.redraw |= accepted;
                accepted
            }
        }
    }
    fn paste(&self, scene: &mut Scene, text: &str) -> bool {
        if !self.current(scene) || scene.controls.views[&self.id].readonly {
            return false;
        }
        scene.insert_text(text)
    }
}

#[test]
fn delayed_cut_and_paste_never_target_a_replacement_selection_or_document() {
    let revision = State::new(1);
    let r = revision.clone();
    let mut scene = Scene::new(move |_| {
        let selected = r.clone();
        let remove = r.clone();
        Drawing::new("Editor", |_, _| {})
            .on_clipboard(
                move || Some((selected.get(), "x".into())),
                move |_| remove.set(3),
            )
            .on_text(|_| panic!("stale paste"))
    });
    scene.update(300, 200, 1).unwrap();
    let cut = Responder::new(&scene, false, true).unwrap();
    revision.set(2);
    cut.cut(&mut scene);
    assert_eq!(revision.get(), 2);
    Responder::new(&scene, false, true).unwrap().cut(&mut scene);
    assert_eq!(revision.get(), 3);
    let paste = Responder::new(&scene, true, false).unwrap();
    scene.change_document();
    scene.update(300, 200, 1).unwrap();
    assert!(!paste.paste(&mut scene, "x"));
}

#[cfg(target_os = "sumi")]
mod guest {
    use super::*;
    use std::os::sumi::{handle::IntoRawHandle, startup};
    use sumi::{
        Intent,
        lifecycle::{
            Dispatcher, Launch,
            activation::{Connection, Incoming},
        },
    };
    use sumi_rt::{Handle, SIG_PEER_CLOSED, SIG_READABLE, deadline_after, wait_async};
    use sumi_window::{Event as Wire, Window};

    const WINDOW: u64 = 1;
    const APPLICATION: u64 = 2;
    const CLIPBOARD: u64 = 3;
    const PICKER: u64 = 4;
    const PUBLISH: u64 = 5;
    type PendingCopy = (
        sumi::lifecycle::activation::Publication,
        Box<dyn FnOnce(bool)>,
    );
    const TIMEOUT: u64 = 10_000_000_000;

    impl From<sumi_rt::Error> for Error {
        fn from(error: sumi_rt::Error) -> Self {
            Self::Platform(sumi_proto::from_error(error))
        }
    }

    pub(super) struct Broker {
        document: Option<super::DocumentHandler>,
        exports: Exports,
        pub(super) waiting_document: bool,
        pub(super) session_ending: bool,
        untitled_request: Option<u64>,
        connection: Connection,
        pub(super) events: background::Events,
        window_armed: bool,
        gesture: Option<sumi_proto::window::Gesture>,
        picker: Option<sumi::lifecycle::activation::Picker>,
        pub(super) export: Option<ExportHandler>,
        publishing: Option<PendingCopy>,
        extra_key: u64,
        roots: BTreeMap<u64, Root>,
        clipboard: Option<sumi::clipboard::Clipboard>,
        focus: Option<u64>,
        key: Option<u16>,
        responder: Option<Responder>,
        drag: Option<drag::Source>,
        held: bool,
        preview: Option<drag::Target>,
        move_support: bool,
    }

    struct Root {
        slot: u64,
        surface: auxiliary::Surface,
        lease: sumi::lifecycle::activation::RootLease,
        armed: bool,
    }
    impl Broker {
        fn remove_root(&mut self, key: u64) {
            if let Some(r) = self.roots.remove(&key) {
                r.surface.destroy(self.session_ending);
                if !self.session_ending {
                    let _ = self.connection.release_root(r.lease);
                }
            }
        }
        pub(super) fn clear_roots(&mut self) {
            while let Some(&key) = self.roots.keys().next() {
                self.remove_root(key);
            }
        }
        pub(super) fn pump(&mut self, extra: Option<&Extra>, prepared: bool) {
            if let Some(extra) = extra
                && extra.request.take()
                && !prepared
                && self.roots.len() < 2
                && let Some(gesture) = self.gesture.take()
                && let Some(key) = self.extra_key.checked_add(1)
                && key != u64::MAX // Reserved for Inbox completions.
                && let Ok((end, lease)) = self.connection.reserve_root(&gesture)
            {
                match Window::connect_ordered(Handle(end.into_raw_handle()), &extra.title, 600, 400)
                {
                    Ok(w) => {
                        let slot = if self.roots.values().any(|r| r.slot == 2) {
                            3
                        } else {
                            2
                        };
                        self.extra_key = key;
                        self.roots.insert(
                            key,
                            Root {
                                slot,
                                lease,
                                surface: auxiliary::Surface::new(w, (extra.build)(slot)),
                                armed: false,
                            },
                        );
                    }
                    Err(_) => {
                        let _ = self.connection.release_root(lease);
                    }
                }
            }
            let port = self.port();
            let mut closed = Vec::new();
            for (&key, root) in &mut self.roots {
                if !matches!(root.surface.pump(prepared), Ok(true))
                    || (!root.armed && root.surface.arm(port, key).is_err())
                {
                    closed.push(key);
                } else {
                    root.armed = true;
                }
            }
            for key in closed {
                self.remove_root(key);
            }
        }

        fn port(&self) -> Handle {
            self.events.port()
        }

        pub(super) fn advertise_drops(&mut self, scene: &Scene) {
            if !self.move_support
                && let Some(clip) = &self.clipboard
                && drag::Target::preview(scene).is_some()
            {
                self.move_support = clip.enable_move_drops().is_ok();
            }
        }
        fn arm_clipboard(&mut self) {
            if let Some(clip) = &self.clipboard
                && wait_async(
                    clip.handle(),
                    SIG_READABLE | SIG_PEER_CLOSED,
                    self.port(),
                    CLIPBOARD,
                )
                .is_err()
            {
                self.clipboard = None;
            }
        }
        fn cancel(&mut self) {
            if let Some(clip) = &mut self.clipboard {
                clip.invalidate()
            }
            self.key = None;
            self.drag = None;
            self.held = false;
            self.preview = None;
            self.responder = None;
        }
        pub(super) fn input(&mut self, wire: &Wire, scene: &mut Scene, prepared: bool) {
            let batch = match wire {
                Wire::Input(b) => Some((b.epoch, b.events.as_slice())),
                Wire::Ordered(b) => Some((b.epoch, b.events.as_slice())),
                _ => None,
            };
            let press =
                batch.and_then(|(epoch, events)| exchange_press(events).map(|p| (epoch, p)));
            match wire {
                Wire::Gesture(g) if !prepared => self.gesture = Some(g.clone()),
                Wire::Focus(_) | Wire::Close => self.gesture = None,
                _ if press.is_some() => self.gesture = None,
                _ => (),
            }
            if self.clipboard.is_none() && self.document.is_none() && self.export.is_none() {
                return;
            }
            if prepared {
                self.cancel();
                return;
            }
            match wire {
                Wire::Focus(f) => {
                    self.cancel();
                    self.focus = f.focused.then_some(f.epoch);
                }
                Wire::Input(_) | Wire::Ordered(_) => {
                    use sumi_proto::window::{BUTTON, MOTION};
                    let Some((epoch, events)) = batch else { return };
                    if let Some((_, key)) = press {
                        self.cancel();
                        if self.focus == Some(epoch) && scene.popup.is_none() {
                            self.key = key;
                            self.drag = drag::Source::pressed(scene, events);
                        }
                    } else if let Some(source) = &self.drag {
                        let released = events
                            .iter()
                            .any(|e| (e.kind, e.code, e.value) == (BUTTON, 1, 0));
                        if self.focus != Some(epoch) || !source.active(scene) {
                            self.cancel();
                        } else if self.held
                            && let Some(clip) = &mut self.clipboard
                        {
                            let sent = if released {
                                self.held = false;
                                clip.drag_release()
                            } else if events.iter().any(|e| e.kind == MOTION) {
                                clip.drag_motion()
                            } else {
                                return;
                            };
                            if sent.is_err() {
                                self.cancel();
                            }
                        } else if released {
                            self.cancel()
                        }
                    }
                }
                Wire::Activity(a) if a.main_visibility != sumi_proto::window::VISIBLE => {
                    self.cancel()
                }
                Wire::Text(_) | Wire::Close => self.cancel(),
                Wire::Gesture(g) if Some(g.epoch) == self.focus => {
                    if let Some(source) = &self.drag {
                        self.gesture = None;
                        let snapshot = &source.snapshot;
                        if source.unchanged(scene)
                            && let Some(clip) = &mut self.clipboard
                            && clip
                                .begin_drag(
                                    g,
                                    &snapshot.text,
                                    snapshot.operation == DragOperation::Move,
                                    false,
                                )
                                .is_ok()
                        {
                            self.held = true;
                        } else {
                            self.cancel();
                        }
                        return;
                    }
                    let Some(key) = self.key.take() else { return };
                    if key == 22 {
                        if self.publishing.is_none()
                            && self.picker.is_none()
                            && let Some(request) = self.export.as_ref().and_then(|f| f())
                        {
                            let pending =
                                self.connection
                                    .publish_copy(g, &request.name, &request.bytes);
                            if let Ok(p) = pending
                                && wait_async(
                                    p.handle(),
                                    SIG_READABLE | SIG_PEER_CLOSED,
                                    self.port(),
                                    PUBLISH,
                                )
                                .is_ok()
                            {
                                self.publishing = Some((p, request.completed));
                            } else {
                                (request.completed)(false);
                            }
                        }
                        return;
                    }
                    if key == 18 {
                        if self.document.is_some()
                            && self.picker.is_none()
                            && scene.takes_document()
                            && let Ok(p) = self.connection.pick_document(g)
                            && wait_async(
                                p.handle(),
                                SIG_READABLE | SIG_PEER_CLOSED,
                                self.port(),
                                PICKER,
                            )
                            .is_ok()
                        {
                            self.picker = Some(p);
                        }
                        return;
                    }
                    if self.clipboard.is_none() {
                        return;
                    }
                    let Some(target) = Responder::new(scene, key == 25, key == 27) else {
                        return;
                    };
                    let clip = self.clipboard.as_mut().unwrap();
                    let sent = if let Some(bytes) = &target.rich {
                        // Only a validated ClipboardSelection can supply these bytes.
                        let Ok(snapshot) =
                            sumi::clipboard::RichSelection::new(&target.selection, bytes, false)
                        else {
                            return;
                        };
                        if key == 27 {
                            clip.cut_rich(g, snapshot)
                        } else {
                            clip.copy_rich(g, snapshot)
                        }
                    } else {
                        match key {
                            6 => clip.copy(g, &target.selection),
                            27 => clip.cut(g, &target.selection),
                            _ if target.prefer_rich => clip.paste_rich(g),
                            _ => clip.paste(g),
                        }
                    };
                    if sent.is_ok() {
                        self.responder = Some(target)
                    }
                }
                _ => (),
            }
        }
        fn receive_clipboard(&mut self, scene: &mut Scene, prepared: bool) {
            use sumi::clipboard::Event;
            // Fetch is lazy. Selection or secrecy can change after release
            // without a pointer event or a rebuild of the scene.
            if prepared
                || self
                    .drag
                    .as_ref()
                    .is_some_and(|source| !source.unchanged(scene))
            {
                self.cancel()
            }
            let Some(clip) = &mut self.clipboard else {
                return;
            };
            let target = self.responder.as_ref();
            let preview = &mut self.preview;
            let result = {
                // One incoming message selects exactly one synchronous handler.
                let ui = std::cell::RefCell::new(&mut *scene);
                clip.receive_exchange(
                    self.focus,
                    deadline_after(TIMEOUT),
                    |content| target.is_some_and(|t| t.insert(&mut ui.borrow_mut(), content)),
                    |text, moving| {
                        !prepared
                            && preview
                                .take()
                                .is_some_and(|p| p.publish(&mut ui.borrow_mut(), text, moving))
                    },
                )
            };
            match result {
                Ok(Event::Idle) => (),
                Ok(Event::Preview(on)) => {
                    self.preview = if on && !prepared {
                        drag::Target::preview(scene)
                    } else {
                        None
                    };
                }
                Ok(Event::Dropped(_)) => self.preview = None,
                Ok(Event::DragEnded) => {
                    // A copy or refusal ends only its matching drag. It
                    // never authorizes deleting the source selection.
                    self.held = false;
                    self.drag = None;
                }
                Ok(Event::Moved) => {
                    if let Some(source) = self.drag.take()
                        && !self.held
                        && !prepared
                    {
                        source.moved(scene);
                    }
                }
                Ok(event) => {
                    if let Some(t) = self.responder.take()
                        && event == Event::Cut
                    {
                        t.cut(scene)
                    }
                }
                Err(_) => {
                    self.clipboard = None;
                    self.cancel();
                }
            }
            self.arm_clipboard();
        }
        pub(super) fn register(&mut self, app: &Dispatcher<()>) -> Result<()> {
            let handlers = handlers(self.document.is_some());
            if self.exports.0.is_empty() {
                self.connection.register(app, handlers)?;
            } else {
                self.connection.register_actions(
                    app,
                    handlers,
                    self.exports.0.iter().map(|(m, _)| m.clone()).collect(),
                )?;
            }
            self.arm()
        }

        fn arm(&self) -> Result<()> {
            wait_async(
                self.connection.handle(),
                SIG_READABLE | SIG_PEER_CLOSED,
                self.port(),
                APPLICATION,
            )?;
            Ok(())
        }

        // appd revokes leases before broadcasting the decision. Give the
        // authenticated endpoint one read within the 500 ms exit grace.
        pub(super) fn terminal_after_loss(&mut self, app: &mut Dispatcher<()>) -> bool {
            self.session_ending = super::terminal_after_loss(app, || {
                match self.connection.incoming(deadline_after(100_000_000)).ok()? {
                    Incoming::Termination(message) => Some(message),
                    Incoming::Work(_) => None,
                }
            });
            if self.session_ending {
                self.cancel();
            }
            self.session_ending
        }

        pub(super) fn wait(
            &mut self,
            w: &mut Window,
            app: &mut Dispatcher<()>,
            scene: &mut Scene,
        ) -> Result<Option<Wire>> {
            self.connection.flush_votes(app)?;
            // Synchronous frame operations may have queued surface events.
            if let Some(event) = w.poll()? {
                return Ok(Some(event));
            }
            if !self.window_armed {
                w.arm(self.port(), WINDOW)?;
                self.window_armed = true;
            }
            let roots = self.roots.values().map(|r| r.surface.wake_at());
            let until = roots.fold(w.wake_at(), u64::min);
            let Some(key) = self.events.wait(until)? else {
                return Ok(None);
            };
            match key {
                WINDOW => self.window_armed = false,
                PICKER => {
                    if let Some(p) = self.picker.take()
                        && !app.prepared()
                        && let Some(handle) = self.document.as_ref()
                        // The app can have asked something since.
                        && scene.hand_over(|| {
                            let (file, (name, _)) = p.finish().ok()?;
                            use sumi::document::selected::Selected;
                            Selected::read(file, &name).and_then(handle).ok()
                        })
                    {
                        self.cancel();
                        scene.change_document();
                    }
                }
                PUBLISH => {
                    if let Some((publication, notify)) = self.publishing.take() {
                        notify(publication.finish().is_ok());
                    }
                }
                key if key > PUBLISH && key <= self.extra_key => {
                    if let Some(r) = self.roots.get_mut(&key) {
                        r.armed = false;
                    }
                }
                CLIPBOARD => self.receive_clipboard(scene, app.prepared()),
                APPLICATION => {
                    match self.connection.incoming(deadline_after(TIMEOUT))? {
                        Incoming::Work(work)
                            if work.intent == Intent::Action && !app.prepared() =>
                        {
                            self.waiting_document = false;
                            let request = work.request;
                            let value = self
                                .connection
                                .invocation(work, deadline_after(TIMEOUT))
                                .ok()
                                .and_then(|v| self.exports.invoke(v.caller, &v.call));
                            if let Some(value) = value {
                                self.connection.complete_action(request, value, None)?;
                            } else {
                                self.connection.complete(request, sumi::Reply::Failed)?;
                            }
                        }
                        Incoming::Work(work) => {
                            let cold = std::mem::take(&mut self.waiting_document);
                            let answer = if work.intent == Intent::New
                                && self.untitled_request.take() == Some(work.request)
                            {
                                sumi::Reply::Handled
                            } else if work.intent == Intent::Documents {
                                self.cancel();
                                match (self.document.as_ref(), work.transfer, work.document) {
                                    (Some(handle), Some(file), Some((name, _)))
                                        if !app.prepared() =>
                                    {
                                        let read = || {
                                            use sumi::document::selected::Selected;
                                            Selected::read(file, &name).and_then(handle).ok()
                                        };
                                        if scene.hand_over(read) {
                                            scene.change_document();
                                            sumi::Reply::Handled
                                        } else {
                                            if cold {
                                                app.quit();
                                            }
                                            sumi::Reply::Failed
                                        }
                                    }
                                    _ => sumi::Reply::Unsupported,
                                }
                            } else {
                                activate(app, work.intent)
                            };
                            self.connection.complete(work.request, answer)?;
                        }
                        Incoming::Termination(message) => {
                            self.cancel();
                            if !app.session_message(message) {
                                return Err(Error::Platform(sumi_proto::BAD_MESSAGE));
                            }
                            use sumi_proto::app::termination::Step;
                            self.session_ending =
                                matches!(message.step, Step::Commit | Step::Force);
                        }
                    }
                    if !self.session_ending {
                        self.arm()?;
                    }
                }
                _ => return Err(Error::Platform(sumi_proto::BAD_MESSAGE)),
            }
            Ok(None)
        }
    }

    pub(super) fn start(
        title: &str,
        size: (u32, u32),
        document: Option<super::DocumentHandler>,
        exports: Exports,
    ) -> Result<(Option<Broker>, Option<Window>, Launch)> {
        Ok(
            match (startup::take("application"), startup::take("window")) {
                (Some(endpoint), Some(surface)) => {
                    let (connection, mut launch) =
                        Connection::start(endpoint, 0, deadline_after(TIMEOUT))?;
                    let window = Window::connect_ordered(
                        Handle(surface.into_raw_handle()),
                        title,
                        size.0,
                        size.1,
                    )?;
                    let (generation, id) = window.identity();
                    // The broker session remains in launch.instance. Windowd
                    // assigns its own generation for surface activity.
                    launch.generation = generation;
                    launch.window = id;
                    let session = launch.instance.ok_or(Error::NoWindow)?.session;
                    let mut broker = Broker {
                        exports,
                        waiting_document: launch.reason == Intent::Documents,
                        session_ending: false,
                        untitled_request: (launch.reason == Intent::Launch && document.is_some())
                            .then_some(launch.instance.ok_or(Error::NoWindow)?.serial),
                        document,
                        connection,
                        events: background::Events::new()?,
                        window_armed: false,
                        gesture: None,
                        picker: None,
                        export: None,
                        publishing: None,
                        extra_key: PUBLISH,
                        roots: Default::default(),
                        focus: None,
                        key: None,
                        responder: None,
                        drag: None,
                        held: false,
                        preview: None,
                        move_support: false,
                        clipboard: sumi::clipboard::Clipboard::take(
                            session,
                            deadline_after(TIMEOUT),
                        )
                        .ok()
                        .flatten(),
                    };
                    broker.arm_clipboard();
                    (Some(broker), Some(window), launch)
                }
                (None, None) => (
                    None,
                    None,
                    Launch {
                        reason: Intent::Direct,
                        instance: None,
                        window: 0,
                        generation: 0,
                    },
                ),
                _ => return Err(Error::NoWindow),
            },
        )
    }
}

// Keep every direct transport error inside this boundary. The dispatcher
// must deliver DesktopLost and close the scene before another worker pump.
#[cfg(any(test, target_os = "sumi"))]
fn direct_event<T>(
    app: &mut sumi::lifecycle::Dispatcher<()>,
    read: impl FnOnce() -> Result<Option<T>>,
) -> Option<T> {
    match read() {
        Ok(event) => event,
        Err(_) => {
            app.lost();
            None
        }
    }
}

#[cfg(target_os = "sumi")]
fn run(
    title: &str,
    mut scene: Scene,
    mut observer: Option<Observer>,
    size: (u32, u32),
    mut closing: Closing,
    document: Option<DocumentHandler>,
    services: (
        Exports,
        Option<Extra>,
        Option<ExportHandler>,
        Option<background::Prepare>,
    ),
) -> Result<()> {
    use sumi::lifecycle::{Dispatcher, Event};
    use sumi_proto::window::{Configure, VISIBLE};
    use sumi_window::{Event as Wire, Window};
    let (mut broker, mut win, launch) = guest::start(title, size, document, services.0)?;
    if let Some(b) = broker.as_mut() {
        b.export = services.2;
    }
    let mut direct = if broker.is_none() && services.3.is_some() {
        Some(background::Events::new()?)
    } else {
        None
    };
    let mut direct_armed = false;
    let mut app = Dispatcher::<()>::new(launch);
    const PEER_CLOSED: i32 = sumi_proto::from_error(sumi_rt::Error::PeerClosed);
    let mut config: Option<Configure> = None;
    let mut redraw = false;
    let mut active = false;
    let mut text = TextMode::Off;
    loop {
        while let Some(event) = next_event(&mut app, &mut observer, &mut closing) {
            match event {
                Event::DidFinishLaunching(_) if broker.is_none() => {
                    let w = Window::direct_ordered(title, size.0, size.1)?;
                    let (generation, id) = w.identity();
                    if !app.attach_direct(generation, id) {
                        return Err(Error::NoWindow);
                    }
                    win = Some(w);
                }
                Event::ShouldClose(_) | Event::ShouldTerminate(_) if closing.pending.is_some() => {
                    scene.cancel()
                }
                Event::WillClose => {
                    // LastWindowClosed requests termination again. The
                    // approved window is no longer available for a veto.
                    if let Some(b) = broker.as_mut() {
                        b.clear_roots();
                    }
                    closing = Closing::default();
                    scene.close();
                    let window = win.take().ok_or(Error::NoWindow)?;
                    retire_window(
                        window,
                        broker.as_ref().is_some_and(|b| b.session_ending),
                        Window::destroy,
                    )?;
                    app.destroyed()
                }
                Event::DesktopLost => {
                    scene.close();
                    return Err(Error::NoWindow);
                }
                _ => (),
            }
        }
        if app.ended() {
            return Ok(());
        }
        // Prepared sessions stay frozen until cancellation or exit.
        if !app.prepared()
            && let Some(prepare) = &services.3
            && let Some(events) = broker.as_mut().map(|b| &mut b.events).or(direct.as_mut())
            && events.pump(prepare)
        {
            continue;
        }
        if let Some(b) = broker.as_mut() {
            b.pump(services.1.as_ref(), app.prepared());
        }
        let w = win.as_mut().ok_or(Error::NoWindow)?;
        if let Some(c) = &config
            && !broker.as_ref().is_some_and(|b| b.waiting_document)
        {
            if let Err(error) = draw::draw(w, &mut scene, c, active, &mut redraw, &mut text) {
                // A failed channel write can report PeerClosed before
                // the next receive marks the window disconnected.
                let peer_closed = matches!(error, Error::Platform(PEER_CLOSED));
                if !w.connected() || peer_closed {
                    if !broker
                        .as_mut()
                        .is_some_and(|b| b.terminal_after_loss(&mut app))
                    {
                        app.lost();
                    }
                    continue;
                }
                return Err(error);
            }
            if let Some(b) = broker.as_mut() {
                b.advertise_drops(&scene);
            }
        }
        let event = if let Some(broker) = &mut broker {
            match broker.wait(w, &mut app, &mut scene) {
                Ok(None) => continue,
                Ok(Some(event)) => Ok(event),
                Err(_) if !w.connected() && broker.terminal_after_loss(&mut app) => {
                    continue;
                }
                Err(error) => Err(error),
            }
        } else {
            let Some(event) = direct_event(&mut app, || {
                let Some(events) = &mut direct else {
                    return w.wait().map(Some).map_err(Error::from);
                };
                if let Some(event) = w.poll()? {
                    return Ok(Some(event));
                }
                if !direct_armed {
                    w.arm(events.port(), 1)?;
                    direct_armed = true;
                }
                if events.wait(w.wake_at())?.is_some() {
                    direct_armed = false;
                }
                Ok(None)
            }) else {
                continue;
            };
            Ok(event)
        };
        if let (Some(broker), Ok(wire)) = (&mut broker, &event) {
            broker.input(wire, &mut scene, app.prepared());
        }
        if let Ok(wire) = &event {
            auxiliary::picture(&mut scene, wire)
        }
        match event {
            Ok(Wire::Configure(c)) => {
                app.configured(&c);
                if config.is_none()
                    && let Some(broker) = &mut broker
                {
                    broker.register(&app)?;
                }
                config = Some(c);
                redraw = true
            }
            Ok(Wire::FrameDone(_)) => app.opened(),
            Ok(Wire::Redraw | Wire::Discarded(_)) => redraw = true,
            Ok(Wire::Focus(f)) => {
                active = f.focused;
                app.focus(active);
                if !active || f.reset {
                    scene.cancel()
                }
                redraw = true
            }
            Ok(Wire::Activity(a)) => {
                app.activity(&a);
                if a.main_visibility != VISIBLE {
                    scene.cancel()
                }
            }
            Ok(event @ (Wire::Input(_) | Wire::Ordered(_))) if !app.prepared() => {
                auxiliary::input(&mut scene, event)?
            }
            Ok(Wire::Close) => app.close(),
            Err(_) => app.lost(),
            _ => (),
        }
    }
}

#[test]
fn scalar_exports_require_explicit_declarations_and_validate_each_call() {
    let mut m = Method {
        name: "double".into(),
        arguments: vec![Type::Integer],
        result: Type::Integer,
        policy: Caller::User,
    };
    let app = App::new("Test")
        .export(m.clone(), |args| match args {
            [Value::Integer(1)] => Some(Value::Integer(2)),
            [Value::Integer(_)] => Some(Value::Unit),
            _ => panic!("invalid arguments reached handler"),
        })
        .unwrap();
    let mut call = Call {
        name: m.name.clone(),
        arguments: vec![Value::Integer(1)],
    };
    assert_eq!(
        app.exports.invoke(Caller::User, &call),
        Some(Value::Integer(2))
    );
    assert_eq!(app.exports.invoke(Caller::Public, &call), None);
    call.arguments[0] = Value::Integer(3);
    assert_eq!(app.exports.invoke(Caller::User, &call), None);
    call.arguments[0] = Value::Boolean(true);
    assert_eq!(app.exports.invoke(Caller::User, &call), None);
    assert!(app.export(m.clone(), |_| None).is_err());
    m.result = Type::Document;
    assert!(App::new("Test").export(m, |_| None).is_err());
}

#[test]
fn oversized_scalar_reply_fails_only_the_invocation() {
    let app = App::new("Test")
        .export(
            Method {
                name: "repeat".into(),
                arguments: vec![Type::Integer],
                result: Type::String,
                policy: Caller::User,
            },
            |args| match args {
                [Value::Integer(n)] => Some(Value::String("é".repeat(*n as usize))),
                _ => None,
            },
        )
        .unwrap();
    let invoke = |n| {
        app.exports.invoke(
            Caller::User,
            &Call {
                name: "repeat".into(),
                arguments: vec![Value::Integer(n)],
            },
        )
    };
    assert_eq!(invoke(2049), None);
    assert_eq!(invoke(2048), Some(Value::String("é".repeat(2048))));
}

#[test]
fn refusal_by_a_bounded_canvas_does_not_acknowledge_paste() {
    let mut scene =
        Scene::new(|_| Drawing::new("Editor", |_, _| {}).on_text_checked(|text| text.len() <= 3));
    scene.update(300, 200, 1).unwrap();
    let paste = Responder::new(&scene, true, false).unwrap();
    assert!(!paste.paste(&mut scene, "long"));
    assert!(paste.paste(&mut scene, "ok"));
}

#[test]
fn deferred_replies_are_bound_to_one_request_and_session_allow_waits_for_commit() {
    use sumi::{
        Instance, Intent,
        lifecycle::{Dispatcher, Event::*, Launch},
    };
    use sumi_proto::app::termination::{Attempt, Message, Reason, Step};
    let instance = Instance {
        session: 1,
        serial: 3,
    };
    let mut app = Dispatcher::new(Launch {
        reason: Intent::Launch,
        instance: Some(instance),
        window: 4,
        generation: 1,
    });
    let replies = Rc::new(std::cell::RefCell::new(Vec::new()));
    let out = replies.clone();
    let mut ui = App::new("Editor").on_close(move |_, reply| out.borrow_mut().push(reply));
    let mut poll = |app: &mut Dispatcher<()>| next_event(app, &mut None, &mut ui.closing);
    while poll(&mut app).is_some() {}
    app.opened();
    assert!(matches!(poll(&mut app), Some(DidOpen(4))));
    for quit in [false, true] {
        if quit {
            app.quit()
        } else {
            app.close()
        }
        assert!(matches!(
            poll(&mut app),
            Some(ShouldClose(_) | ShouldTerminate(_))
        ));
        assert!(poll(&mut app).is_none());
        replies.borrow_mut().pop().unwrap()(false);
        assert!(poll(&mut app).is_none());
    }
    let message = |number, step| Message {
        instance,
        attempt: Attempt { session: 1, number },
        step,
    };
    for number in [1, 2] {
        assert!(app.session_message(message(number, Step::Prepare(Reason::Logout))));
        assert!(matches!(poll(&mut app), Some(ShouldTerminate(_))));
        assert_eq!(app.take_vote(), Some(message(number, Step::Pending)));
        if number == 1 {
            assert!(app.session_message(message(1, Step::Abort)));
            assert!(matches!(poll(&mut app), Some(TerminationCancelled(_))));
        }
    }
    replies.borrow_mut().remove(0)(true);
    assert!(poll(&mut app).is_none());
    assert_eq!(app.take_vote(), None);
    replies.borrow_mut().pop().unwrap()(true);
    assert!(poll(&mut app).is_none());
    assert_eq!(app.take_vote(), Some(message(2, Step::Ready)));
    assert!(app.prepared());
    assert!(app.session_message(message(2, Step::Commit)));
    assert!(matches!(poll(&mut app), Some(WillTerminate)));
    assert!(matches!(poll(&mut app), Some(WillClose)));
}

#[cfg(any(test, target_os = "sumi"))]
impl Scene {
    // A single batch can hold printable characters, pointer changes and Enter.
    // The wire decoder checks that edit indices are unique and increasing.
    fn dispatch_input(
        &mut self,
        events: Vec<sumi_proto::window::LocalInput>,
        edits: Vec<sumi_proto::window::Edit>,
    ) -> Result<()> {
        use sumi_proto::window::{BUTTON, COMMIT_TEXT, KEY, MOTION, PREEDIT, SCROLL};
        // As in the terminal.
        const WHEEL_LINES: i32 = 3;
        // A person presses what the last picture shows, whatever the input before that changes.
        let look = |e: &sumi_proto::window::LocalInput| {
            let (x, y) = e.position.filter(|_| e.kind == BUTTON)?;
            Some(self.look(x, y))
        };
        let seen: Vec<_> = events.iter().map(look).collect();
        let mut edits = edits.into_iter().peekable();
        for (i, e) in events.into_iter().enumerate() {
            if let Some(edit) = edits.next_if(|edit| usize::from(edit.index) == i) {
                // A paired edit owns the physical key, including Escape
                // cancelling composition. Only committed text searches rows.
                if self.popup.is_some() {
                    if edit.kind == COMMIT_TEXT {
                        for ch in edit.text.chars() {
                            if self.menu_key(MenuKey::Type(ch)).is_err() {
                                break;
                            }
                        }
                    }
                } else if edit.kind == COMMIT_TEXT {
                    self.commit_text(&edit.text);
                } else {
                    let _ = self.edit(Edit::Preedit(if edit.kind == PREEDIT {
                        &edit.text
                    } else {
                        ""
                    }));
                }
                continue;
            }
            if e.ends_composition() {
                self.tree.cancel_preedit();
            }
            match (e.kind, e.position) {
                (KEY, _) if e.value > 0 => self.key(e.code, e.mods, e.value != 1),
                (BUTTON, _) if matches!(e.code, 1 | 2) => {
                    if let Some(seen) = &seen[i] {
                        self.button(seen, e.code == 2, e.value != 0, e.mods)?
                    }
                }
                (MOTION, Some((x, y))) if e.code == SCROLL => {
                    self.wheel(x, y, e.value.saturating_mul(WHEEL_LINES))?
                }
                (MOTION, Some((x, y))) => self.motion(x, y),
                _ => (),
            }
        }
        Ok(())
    }
}

#[test]
fn batched_text_precedes_the_next_control_key() {
    use sumi_proto::window::{COMMIT_TEXT, KEY, LocalInput};
    let text = Rc::new(std::cell::RefCell::new(String::new()));
    let output = text.clone();
    let mut scene = Scene::new(move |_| {
        let keys = output.clone();
        let chars = output.clone();
        Drawing::new("Editor", |_, _| {})
            .on_text(move |s| chars.borrow_mut().push_str(s))
            .on_key(move |code, _, _| {
                assert_eq!(code, 40);
                keys.borrow_mut().push('|');
                true
            })
    });
    scene.update(300, 200, 1).unwrap();
    let events = [28, 40, 29].map(|code| LocalInput {
        time_ns: 1,
        kind: KEY,
        code,
        value: 1,
        mods: 0,
        position: None,
    });
    let edits = [(0, "y"), (2, "z")].map(|(index, text)| sumi_proto::window::Edit {
        index,
        kind: COMMIT_TEXT,
        text: text.into(),
    });
    scene.dispatch_input(events.into(), edits.into()).unwrap();
    assert_eq!(&*text.borrow(), "y|z");
}

#[test]
fn the_wheel_reaches_the_scene() {
    use sumi_proto::window::{BUTTON, LocalInput, MOTION, SCROLL};
    let clicked = Rc::new(Cell::new(None));
    let last = clicked.clone();
    let mut scene = Scene::new(move |_| {
        let row = |i: u64| {
            let last = last.clone();
            Button::new(format!("Row {i}"), move || last.set(Some(i))).key(i)
        };
        Scroll::new((1..=50).map(row).collect::<Vec<_>>()).key(100)
    });
    scene.update(300, 200, 1).unwrap();
    let event = |kind, code, value| LocalInput {
        time_ns: 1,
        kind,
        code,
        value,
        mods: 0,
        position: Some((20, 100)),
    };
    let wheel = |value| event(MOTION, SCROLL, value);
    let y = |scene: &Scene| {
        let first = scene.id(1).unwrap();
        -scene.tree.local_point(first, 0, 0).unwrap().1
    };
    // One turn is three lines, and a line is a text with the space after it.
    scene.dispatch_input(vec![wheel(1)], vec![]).unwrap();
    assert!(scene.update(300, 200, 1).unwrap());
    let turn = y(&scene);
    assert!((-75..-45).contains(&turn), "{turn}");
    // Turns and a click may come at once, and the click means the row that was in the picture.
    let mut rows = (1..=50).map(|i| (i, scene.tree.bounds(scene.id(i).unwrap()).unwrap()));
    let seen = rows.find(|(_, r)| (r.y..r.y + r.h as i32).contains(&100));
    let press = [event(BUTTON, 1, 1), event(BUTTON, 1, 0)];
    let events = [wheel(1), wheel(2)].into_iter().chain(press);
    scene.dispatch_input(events.collect(), vec![]).unwrap();
    scene.update(300, 200, 1).unwrap();
    assert_eq!(y(&scene), 4 * turn);
    assert_eq!(clicked.get(), Some(seen.unwrap().0));
    // Up, and at the top there is nothing to draw again.
    scene.dispatch_input(vec![wheel(-9)], vec![]).unwrap();
    assert!(scene.update(300, 200, 1).unwrap());
    assert_eq!(y(&scene), 0);
    scene.dispatch_input(vec![wheel(-1)], vec![]).unwrap();
    assert!(!scene.update(300, 200, 1).unwrap());
    scene.dispatch_input(vec![wheel(i32::MAX)], vec![]).unwrap();
    scene.update(300, 200, 1).unwrap();
    assert!(scene.tree.bounds(scene.id(50).unwrap()).unwrap().h > 0);
}

// Match windowd's last gesture-producing press. A repeat alone invalidates
// the previous responder. Releases and modifier changes leave it untouched.
#[cfg(any(test, target_os = "sumi"))]
fn exchange_press(events: &[sumi_proto::window::LocalInput]) -> Option<Option<u16>> {
    use sumi_proto::{
        screen::mods::SUPER,
        window::{BUTTON, KEY},
    };
    if let Some(e) = events
        .iter()
        .rev()
        .find(|e| e.value == 1 && (e.kind == BUTTON || e.kind == KEY && e.code < 0xe0))
    {
        return Some(
            (e.kind == KEY && e.mods == SUPER && matches!(e.code, 6 | 27 | 25 | 18 | 22))
                .then_some(e.code),
        );
    }
    events
        .iter()
        .any(|e| e.kind == KEY && e.value == 2)
        .then_some(None)
}

#[test]
fn mixed_text_and_gesture_use_the_last_press() {
    use sumi_proto::{
        screen::mods::SUPER,
        window::{KEY, LocalInput},
    };
    let key = |code, mods| LocalInput {
        time_ns: 1,
        kind: KEY,
        code,
        value: 1,
        mods,
        position: None,
    };
    for code in [6, 27, 25, 18, 22] {
        assert_eq!(
            exchange_press(&[key(4, 0), key(code, SUPER), key(0xe3, 0)]),
            Some(Some(code))
        );
        assert_eq!(exchange_press(&[key(code, SUPER), key(4, 0)]), Some(None));
        assert_eq!(exchange_press(&[key(code, SUPER)]), Some(Some(code)));
    }
    assert_eq!(exchange_press(&[key(0xe3, 0)]), None);
    assert_eq!(
        exchange_press(&[LocalInput {
            value: 2,
            ..key(4, 0)
        }]),
        Some(None)
    );
}

#[test]
fn rich_cut_rechecks_both_representations_and_paste_requires_opt_in() {
    use sumi::clipboard::Content;
    assert!(ClipboardSelection::rich(1, "private".into(), vec![1], true).is_err());
    let byte = Rc::new(Cell::new(1u8));
    let state = byte.clone();
    let mut scene = Scene::new(move |_| {
        let selected = state.clone();
        let removed = state.clone();
        Drawing::new("Styled", |_, _| {})
            .on_rich_clipboard(
                move || ClipboardSelection::rich(1, "x".into(), vec![selected.get()], false).ok(),
                move |_| removed.set(0),
            )
            .on_rich_paste(|b| b == [0, 255])
            .on_text_checked(|s| s == "plain")
    });
    scene.update(300, 200, 1).unwrap();
    let cut = Responder::new(&scene, false, true).unwrap();
    byte.set(2);
    cut.cut(&mut scene);
    assert_eq!(byte.get(), 2);
    Responder::new(&scene, false, true).unwrap().cut(&mut scene);
    assert_eq!(byte.get(), 0);
    let paste = Responder::new(&scene, true, false).unwrap();
    assert!(paste.insert(&mut scene, Content::Text("plain")));
    assert!(!paste.insert(&mut scene, Content::Rich(&[7])));
    assert!(paste.insert(&mut scene, Content::Rich(&[0, 255])));
    scene.dirty.set(true);
    scene.update(300, 200, 1).unwrap();
    assert!(!paste.insert(&mut scene, Content::Rich(&[0, 255])));
    let paste = Responder::new(&scene, true, false).unwrap();
    scene.change_document();
    assert!(!paste.insert(&mut scene, Content::Rich(&[0, 255])));
    let mut plain =
        Scene::new(|_| Drawing::new("Text", |_, _| {}).on_text(|_| panic!("rich downgraded")));
    plain.update(300, 200, 1).unwrap();
    assert!(
        !Responder::new(&plain, true, false)
            .unwrap()
            .insert(&mut plain, Content::Rich(&[7]))
    );
}

#[cfg(any(test, target_os = "sumi"))]
fn terminal_after_loss(
    app: &mut sumi::lifecycle::Dispatcher<()>,
    incoming: impl FnOnce() -> Option<sumi_proto::app::termination::Message>,
) -> bool {
    use sumi_proto::app::termination::Step;
    app.prepared()
        && incoming().is_some_and(|message| {
            matches!(message.step, Step::Commit | Step::Force) && app.session_message(message)
        })
}

#[test]
fn revoked_surface_preserves_only_a_matching_broker_decision() {
    use sumi::{
        Instance, Intent,
        lifecycle::{Dispatcher, Event::*, Launch},
    };
    use sumi_proto::app::termination::{Attempt, Message, Reason, Step};
    let instance = Instance {
        session: 1,
        serial: 3,
    };
    let message = |number, step| Message {
        instance,
        attempt: Attempt { session: 1, number },
        step,
    };
    for (incoming, accepted) in [
        (Some(message(1, Step::Commit)), true),
        (Some(message(1, Step::Force)), true),
        (Some(message(2, Step::Commit)), false),
        (Some(message(1, Step::Abort)), false),
        (None, false),
    ] {
        let mut app = Dispatcher::new(Launch {
            reason: Intent::Launch,
            instance: Some(instance),
            window: 4,
            generation: 1,
        });
        let mut closing = Closing::default();
        let mut poll = |app: &mut Dispatcher<()>| next_event(app, &mut None, &mut closing);
        while poll(&mut app).is_some() {}
        app.opened();
        assert!(matches!(poll(&mut app), Some(DidOpen(4))));
        assert!(!terminal_after_loss(&mut app, || panic!("no ballot")));
        assert!(app.session_message(message(1, Step::Prepare(Reason::Logout))));
        assert!(matches!(poll(&mut app), Some(ShouldTerminate(_))));
        assert_eq!(app.take_vote(), Some(message(1, Step::Ready)));
        if !terminal_after_loss(&mut app, || incoming) {
            app.lost();
        }
        if accepted {
            assert!(matches!(poll(&mut app), Some(WillTerminate)));
            assert!(matches!(poll(&mut app), Some(WillClose)));
            app.destroyed();
            assert!(matches!(poll(&mut app), Some(DidClose(4))));
        } else {
            assert!(matches!(poll(&mut app), Some(DesktopLost)));
        }
        assert!(app.ended());
    }
}

#[cfg(any(test, target_os = "sumi"))]
fn retire_window<W>(
    window: W,
    revoked: bool,
    destroy: impl FnOnce(W) -> std::result::Result<(), i32>,
) -> Result<()> {
    // A session decision follows revocation. Drop the local handles and
    // mappings without waiting for a reply on a revoked channel.
    if !revoked {
        destroy(window)?;
    }
    Ok(())
}

#[test]
fn revoked_window_does_not_depend_on_a_destroy_reply() {
    let sink = Rc::new(());
    let destroy = |_: Rc<()>| Err(sumi_proto::UNAVAILABLE);
    assert!(retire_window(sink.clone(), true, destroy).is_ok());
    assert_eq!(Rc::strong_count(&sink), 1);
    assert!(matches!(
        retire_window(sink.clone(), false, destroy),
        Err(Error::Platform(sumi_proto::UNAVAILABLE))
    ));
}

/// The title goes to windowd as it is, and it takes no more than this.
#[test]
fn a_title_from_outside_does_not_stop_the_app() {
    use sumi_proto::window::{CreateSurface, NORMAL, title_char};
    for (name, shown) in [
        ("two\nlines\u{202e}", "twolines".to_owned()),
        (&"é".repeat(100), "é".repeat(64)),
        ("Orders", "Orders".into()),
        // The name of the app stands for this one, and that can be as odd.
        ("\n", format!("Shop{}", "é".repeat(62))),
    ] {
        let app = App::new(format!("Sh\nop{}", "é".repeat(100))).window(name, |_| Text::new("x"));
        let title = app.title();
        assert_eq!(title, shown);
        assert!(title.chars().all(title_char));
        let ask = CreateSurface {
            role: NORMAL,
            width: 400,
            height: 200,
            title,
        };
        assert!(ask.encode(&mut [0; 512]).is_ok());
    }
}
