mod background;
pub use background::{Background, Pieces};
mod reading;
pub use reading::Reader;
#[cfg(test)]
mod batches;
#[cfg(test)]
mod chips;
#[cfg(any(test, target_os = "sumi"))]
mod clipboard;
#[cfg(any(test, target_os = "sumi"))]
mod describing;
#[cfg(any(test, target_os = "sumi"))]
mod drag;
#[cfg(any(test, target_os = "sumi"))]
mod draw;
mod exporting;
#[cfg(any(test, target_os = "sumi"))]
mod finding;
pub use exporting::ExportRequest;
pub(crate) mod line;
#[cfg(any(test, target_os = "sumi"))]
mod lost;
pub(crate) mod sheet;
use line::Line;
use sheet::Sheet;
#[cfg(any(test, target_os = "sumi"))]
mod strip;
#[cfg(any(test, target_os = "sumi"))]
use sumi_window::hold::is_press;
#[cfg(test)]
mod menu_input;
#[cfg(test)]
mod pointer_input;
#[cfg(test)]
mod secrets;
#[cfg(test)]
mod selecting;
mod ticking;
#[cfg(any(test, target_os = "sumi"))]
mod views;
use super::*;
use sumi_ui::{Step, Toward, semantics::ArgumentKind};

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

/// A button or a command asks for a new view with this. The view opens for the press of the person
/// that ran it, and one press opens at most one. The desktop accepts Return and the left mouse
/// button, without a modifier, and Super+O if Kami has not opened the document picker with it. It
/// refuses other keys. A request that no input made, such as one from a background job, opens
/// nothing, also not at the next press.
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
/// Who takes the text of a key now. The window has the text of every key, and this is asked at the
/// key's turn, as the focus can have come somewhere else since the last picture.
#[cfg(any(test, target_os = "sumi"))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TextOwner {
    Nobody,
    Responder(Id),
    Menu,
}

pub(crate) fn takes_text(view: &View) -> bool {
    matches!(view.kind, Kind::Field | Kind::Secret) || view.text_handler.is_some()
}
#[cfg(any(test, target_os = "sumi"))]
impl TextOwner {
    pub(crate) fn of(scene: &Scene) -> Self {
        if scene.popup.is_some() {
            Self::Menu
        } else if let Some(field) = scene.field_to_type() {
            Self::Responder(field)
        } else if let Some(id) = scene.taker(takes_text)
            && let view = &scene.controls.views[&id]
            && takes_text(view)
        {
            Self::Responder(id)
        } else {
            Self::Nobody
        }
    }
}
#[cfg(any(test, target_os = "sumi"))]
impl Scene {
    /// A dead key is for a letter in the same element. If something else takes the text by now, the
    /// accent is nobody's, and stays so if the focus comes back. `windowd` still has it, so it is not
    /// forgotten. `Scene::make` looks at this, so it is known before the next key and after each picture.
    pub(crate) fn keep_accent(&mut self, owner: TextOwner) {
        if self.accent.is_some_and(|had| had != owner) {
            self.accent = Some(TextOwner::Nobody)
        }
    }
    /// The window gets or loses the focus. `windowd` forgets a dead key then, and only then.
    fn window_focus(&mut self) {
        self.cancel();
        self.accent = None;
        self.out.clear()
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
    saves: exporting::Offers,
    #[cfg(target_os = "sumi")]
    extra: Option<Extra>,
    exports: Exports,
    document: Option<DocumentHandler>,
    name: String,
    size: (u32, u32),
    closing: Closing,
    observer: Option<Observer>,
    tick: Option<ticking::Tick>,
    window: Option<(String, Scene)>,
    reader: Reader,
    sheet: Sheet,
    line: Option<(&'static str, Line)>,
}
impl App {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            #[cfg(target_os = "sumi")]
            extra: None,
            background: None,
            export: None,
            saves: ExportRequest::default().into(),
            name: name.into(),
            size: (400, 200),
            closing: Closing::default(),
            observer: None,
            tick: None,
            exports: Exports::default(),
            document: None,
            window: None,
            reader: Reader::default(),
            sheet: Sheet::default(),
            line: None,
        }
    }
    /// The place of this app at the top of the desktop, if it has one. See [`Sheet`].
    #[must_use]
    pub fn sheet(&self) -> Sheet {
        self.sheet.clone()
    }
    /// The channel with this name that the desktop gave the program at its start. Few programs have one.
    /// A later call takes the place of this one.
    #[must_use]
    pub fn line(&mut self, name: &'static str) -> Line {
        let line = Line::default();
        self.line = Some((name, line.clone()));
        line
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
    /// Call this at each turn of the loop on the UI thread, just before the window is made: after
    /// something came in, and at the latest after the time that it returned. `None` is that nothing
    /// is to be done until something comes in. Use it to count seconds on the screen, and return
    /// `None` when there is nothing to count, so that the computer can rest. It has to be quick, as
    /// the window waits for it. Nothing is called while the session ends, and it ends with the app.
    /// A later registration replaces the previous one.
    ///
    /// ```
    /// use kami::prelude::*;
    /// use std::time::{Duration, Instant};
    ///
    /// let seconds = State::new(0);
    /// let (now, began) = (seconds.clone(), Instant::now());
    /// let app = App::new("Clock")
    ///     .on_tick(move || {
    ///         now.set(began.elapsed().as_secs());
    ///         Some(Duration::from_secs(1))
    ///     })
    ///     .window("Clock", move |_| Text::new(format!("{} s", seconds.get())));
    /// ```
    pub fn on_tick(mut self, tick: impl FnMut() -> Option<std::time::Duration> + 'static) -> Self {
        self.tick = Some(Box::new(tick));
        self
    }
    /// Super+S requests a copy of the active document under a proposed
    /// leaf in the user's documents directory. The desktop asks first.
    pub fn on_export(mut self, prepare: impl Fn() -> Option<Export> + 'static) -> Self {
        self.export = Some(Box::new(prepare));
        self
    }
    /// A button or a command can offer a file to save too, with a clone of `request`. See [`ExportRequest`].
    /// A later call takes the place of this one.
    pub fn exports(mut self, request: ExportRequest) -> Self {
        self.saves = request.into();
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
    /// A view opens only for a press in the main window, see [`WindowRequest`]. Nothing opens if
    /// two are open, or if the desktop refuses.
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
                (
                    self.exports,
                    self.extra,
                    self.export,
                    self.background,
                    self.reader,
                    self.tick,
                    self.sheet,
                    self.line,
                    self.saves,
                ),
            )
        }
        #[cfg(not(target_os = "sumi"))]
        {
            let _ = (title, scene, self.tick, self.sheet, self.line, self.saves);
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
        if self.strays(false) {
            return false;
        }
        self.go_to_type();
        let taker = self.taker(|v| v.text_handler.is_some());
        let Some(view) = taker.and_then(|id| self.controls.views.get(&id)) else {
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
    /// The keys that select in a paragraph. The arrows alone still scroll. Returns whether it was one.
    fn text_key(&mut self, code: u16, modifiers: u16) -> bool {
        use keys::*;
        let Some(id) = self.focused().filter(|id| self.tree.is_selectable(*id)) else {
            return false;
        };
        if (code, modifiers) == (A, SUPER) {
            return self.tree.select_text(id);
        }
        let to = match code {
            LEFT => Toward::Left,
            RIGHT => Toward::Right,
            UP => Toward::Up,
            DOWN => Toward::Down,
            HOME => Toward::Home,
            END => Toward::End,
            PAGE_UP => Toward::PageUp,
            PAGE_DOWN => Toward::PageDown,
            _ => return false,
        };
        match modifiers {
            SHIFT => self.tree.select_by(to, true),
            0 if matches!(code, LEFT | RIGHT) => self.tree.select_by(to, false),
            _ => false,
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
            self.renew_to_type(|v| v.key_handler.is_some() || v.kind == Kind::Chip)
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
        if matches!(code, RETURN | SPACE) && !self.key_as_shown() {
            return;
        }
        if self.label_key(code, modifiers, repeat) {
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
        let before = self.focused();
        let presses = matches!(code, RETURN | SPACE);
        // These two press a label, with any modifier. Its field, which would send, has not been asked.
        if !(presses && self.is_label())
            && let Some(id) = self.taker(|v| v.key_handler.is_some())
            && let Some(handler) = &self.controls.views[&id].key_handler
        {
            if presses && !self.element_as_shown(id) {
                return;
            }
            let on = self.element(id);
            if handler(code, modifiers, repeat) {
                self.redraw = true;
                if code == RETURN && self.controls.views[&id].kind == Kind::Secret {
                    self.hands.return_taken(id)
                }
                return;
            }
            // It can have changed the window all the same. The key is for the rows that are left then,
            // but not for another element.
            if self.dirty.get() {
                if self.renew().is_err() {
                    return;
                }
                here = self.focused() == before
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
        if here && (self.text_key(code, modifiers) || self.go_to_label(code, modifiers, repeat)) {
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
                let from = self.focused_key();
                if let Some(id) = self.tree.traverse(shift) {
                    self.chose(id);
                    self.focus_unseen(from)
                }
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
                } else if code == RETURN && modifiers == 0 {
                    // It says where the keys go now, and does nothing there yet.
                    self.go_to_type();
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
    /// What had the focus. That can be a text in the area `id`, or for a paste a label or a text from which
    /// it goes to the field `id`.
    focus: Option<Id>,
    // A rebuild can replace handlers while preserving key and focus. A drawing
    // can show another document then, and nothing says so.
    bindings: Rc<Cell<bool>>,
    // A field with the same id has the same state too. So a job that ends
    // meanwhile does not cost it the text.
    field: bool,
    generation: Work,
    revision: Option<u64>,
    selection: String,
    rich: Option<Vec<u8>>,
    prefer_rich: bool,
}

#[cfg(any(test, target_os = "sumi"))]
impl Responder {
    fn new(scene: &Scene, paste: bool, cut: bool) -> Option<Self> {
        let id = scene.taker(|v| {
            if paste {
                v.text_handler.is_some() || v.rich_handler.is_some()
            } else {
                v.kind != Kind::Paragraph && v.clipboard.is_some()
            }
        });
        let rich = |id: &Id| scene.controls.views[id].rich_handler.is_some();
        let field = scene
            .field_to_type()
            .filter(|_| paste && !id.as_ref().is_some_and(rich));
        let id = field.or(id);
        let focus = scene.focused();
        // What a person has selected in a text goes before what is around it.
        let text = focus.filter(|id| !paste && !cut && scene.selection(*id).is_some());
        let id = text.or(id)?;
        let view = scene.controls.views.get(&id)?;
        if scene.closed
            || scene.popup.is_some()
            || scene.dirty.get()
            || (paste && scene.is_astray())
            || ((paste || cut) && view.readonly)
            || (cut && view.field.is_some() && !scene.may_cut(id))
            || (cut && view.kind == Kind::Paragraph && view.clipboard.is_none())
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
            focus,
            generation: scene.work(),
            bindings: scene.dirty.clone(),
            field: view.field.is_some(),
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
            && (self.field || Rc::ptr_eq(&self.bindings, &scene.dirty))
            && scene.focused() == self.focus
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
        let text = scene.controls.views[&self.id].pasted(text);
        scene.insert_text(&text)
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
    use super::{
        clipboard::{COPY, CUT, Clipboard, Desktop, Left, OPEN, Turn},
        describing::{Asked, Describing, Shown, Target},
        exporting::{Save, Saving},
        finding::Finding,
        views::Views,
        *,
    };
    use std::os::sumi::{handle::IntoRawHandle, startup};
    use sumi::{
        Intent,
        lifecycle::{
            Dispatcher, Launch,
            activation::{Connection, Incoming},
        },
    };
    use sumi_exchange::wire::Message;
    use sumi_proto::window::{Gesture, OrderedInput};
    use sumi_rt::{
        Handle, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, clock_get, deadline_after, wait_async,
        wait_one,
    };
    use sumi_window::{Event as Wire, Window};

    const WINDOW: u64 = 1;
    const APPLICATION: u64 = 2;
    const CLIPBOARD: u64 = 3;
    const PICKER: u64 = 4;
    const PUBLISH: u64 = 5;
    const LINE: u64 = 6;
    const TIMEOUT: u64 = 10_000_000_000;

    impl From<sumi_rt::Error> for Error {
        fn from(error: sumi_rt::Error) -> Self {
            Self::Platform(sumi_proto::from_error(error))
        }
    }

    impl Desktop for sumi::clipboard::Clipboard {
        fn request(&mut self, key: u16, g: &Gesture, of: &Responder) -> bool {
            let sent = if let Some(bytes) = &of.rich {
                // Only a validated ClipboardSelection can supply these bytes.
                let Ok(snapshot) = sumi::clipboard::RichSelection::new(&of.selection, bytes, false)
                else {
                    return false;
                };
                if key == CUT {
                    self.cut_rich(g, snapshot)
                } else {
                    self.copy_rich(g, snapshot)
                }
            } else {
                match key {
                    COPY => self.copy(g, &of.selection),
                    CUT => self.cut(g, &of.selection),
                    _ if of.prefer_rich => self.paste_rich(g),
                    _ => self.paste(g),
                }
            };
            sent.is_ok()
        }
        fn begin_drag(&mut self, g: &Gesture, what: &DragText) -> bool {
            let moving = what.operation == DragOperation::Move;
            sumi::clipboard::Clipboard::begin_drag(self, g, &what.text, moving, false).is_ok()
        }
        fn drag_motion(&mut self) -> bool {
            sumi::clipboard::Clipboard::drag_motion(self).is_ok()
        }
        fn drag_release(&mut self) -> bool {
            sumi::clipboard::Clipboard::drag_release(self).is_ok()
        }
        fn invalidate(&mut self) {
            sumi::clipboard::Clipboard::invalidate(self)
        }
        fn message(&mut self) -> sumi::clipboard::Result<Message> {
            sumi::clipboard::Clipboard::message(self, deadline_after(TIMEOUT))
        }
        fn receive(
            &mut self,
            message: Message,
            focus: Option<u64>,
            insert: impl FnOnce(sumi::clipboard::Content<'_>) -> bool,
            drop_text: impl FnOnce(&str, bool) -> bool,
        ) -> sumi::clipboard::Result<sumi::clipboard::Event> {
            self.receive_message(message, focus, insert, drop_text)
        }
    }

    /// What the loop does next.
    pub(super) enum Next {
        Turn(Turn),
        Event(Wire),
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
        pub(super) views: Views,
        picker: Option<sumi::lifecycle::activation::Picker>,
        pub(super) export: Option<ExportHandler>,
        publishing: Saving<sumi::lifecycle::activation::Publication>,
        extra_key: u64,
        roots: BTreeMap<u64, Root>,
        clipboard: Clipboard<sumi::clipboard::Clipboard>,
        session: u64,
        pub(super) describing: Describing,
        pub(super) finding: Finding,
        pub(super) reader: Reader,
        move_support: bool,
        pub(super) sheet: Sheet,
        line: Line,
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
                && let Some(gesture) = self.views.take(clock_get())
                && !prepared
                && self.roots.len() < 2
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
            if let Some((save, gesture)) = self.views.save(clock_get())
                && !prepared
            {
                self.publish(save, &gesture)
            }
            let port = self.port();
            let mut closed = Vec::new();
            for (&key, root) in &mut self.roots {
                if !matches!(
                    root.surface
                        .pump(prepared, &mut self.describing, &mut self.finding),
                    Ok(true)
                ) || (!root.armed && root.surface.arm(port, key).is_err())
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

        /// Nothing is saved while the desktop still owes an answer to a question of this app.
        fn publish(&mut self, save: Save, gesture: &Gesture) {
            let (picks, port) = (self.picker.is_some(), self.port());
            let connection = &self.connection;
            self.publishing.start(save, |name, bytes| {
                let pending = (!picks)
                    .then(|| connection.publish_copy(gesture, name, bytes).ok())
                    .flatten()?;
                let signals = SIG_READABLE | SIG_PEER_CLOSED;
                wait_async(pending.handle(), signals, port, PUBLISH).ok()?;
                Some(pending)
            })
        }

        pub(super) fn take_line(&mut self, name: &str, line: Line) {
            line.open(name, self.port(), LINE);
            self.line = line
        }

        fn port(&self) -> Handle {
            self.events.port()
        }

        pub(super) fn advertise_drops(&mut self, scene: &Scene) {
            if !self.move_support
                && let Some(clip) = &self.clipboard.desktop
                && drag::Target::preview(scene).is_some()
            {
                self.move_support = clip.enable_move_drops().is_ok();
            }
        }
        /// Returns whether the clipboard can still be used, if there is one.
        fn arm_clipboard(&self) -> bool {
            let signals = SIG_READABLE | SIG_PEER_CLOSED;
            self.clipboard.desktop.as_ref().is_none_or(|clip| {
                wait_async(clip.handle(), signals, self.port(), CLIPBOARD).is_ok()
            })
        }
        /// The desktop asks what is in a window. That can also come while input waits. It gets the
        /// window as it is then, and the input goes on waiting.
        fn describe(&mut self, asked: Asked, main: Target<'_>, ending: bool) {
            let session = self.session;
            let more = self.roots.values_mut().map(|r| r.surface.target(session));
            let windows = std::iter::once(main).chain(more);
            let answer = self.describing.answer(asked, windows, ending, clock_get());
            if let Some(desktop) = &self.clipboard.desktop {
                // If there is no room for it, the desktop hears nothing for a second and gives up. After
                // eight such questions in a row it would not ask this app again.
                let _ = desktop.send_reading(&answer);
            }
        }
        /// The next slice of a search in one of the windows. Call this only if no window has input.
        fn search(&mut self, main: Target<'_>, ending: bool) {
            // It has events that were not looked at. They come first, and one can say that it is hidden.
            if self.roots.values().any(|r| r.surface.has_more()) {
                return;
            }
            let session = self.session;
            let more = self.roots.values_mut().map(|r| r.surface.target(session));
            let windows = std::iter::once(main).chain(more);
            self.finding.turn(windows, ending, clock_get)
        }
        /// What a search has to say. Without room for it the desktop hears nothing, as in
        /// [`describe`](Self::describe).
        fn say_found(&mut self) {
            while let Some(answer) = self.finding.say() {
                if let Some(desktop) = &self.clipboard.desktop {
                    let _ = desktop.send_reading(&answer);
                }
            }
        }
        /// What this app wants to know of other windows.
        pub(super) fn read(&self) {
            let desktop = self.clipboard.desktop.as_ref();
            let send = |m: &Message| desktop.is_some_and(|d| d.send_reading(m).is_ok());
            let unread = || desktop.is_some_and(|d| wait_one(d.handle(), SIG_READABLE, 0).is_ok());
            let desktop = desktop.is_some().then_some(reading::Desktop {
                session: self.session,
                send: &send,
                unread: &unread,
            });
            self.reader.turn(clock_get(), desktop)
        }
        /// The earliest time at which something is to be done even if nothing arrives.
        fn deadline(&self, ending: bool) -> u64 {
            let roots = self.roots.values().map(|r| r.surface.wake_at());
            roots
                .chain([
                    self.clipboard.deadline(),
                    self.describing.deadline(),
                    self.finding.deadline(),
                    self.reader.deadline(ending),
                    self.views.deadline(),
                ])
                .fold(WAIT_FOREVER, u64::min)
        }
        /// What came from the window. Input and its proofs can have to wait, and so can the wish
        /// to close it.
        fn arrived(&mut self, event: Wire, scene: &mut Scene) -> Option<Next> {
            match event {
                Wire::Input(b) => {
                    let batch = OrderedInput {
                        epoch: b.epoch,
                        events: b.events,
                        edits: Vec::new(),
                    };
                    self.clipboard.batch(batch, scene)
                }
                Wire::Ordered(b) => self.clipboard.batch(b, scene),
                Wire::Gesture(g) => self.clipboard.push(Turn::Proof(g)),
                Wire::Close => self.clipboard.push(Turn::Close),
                event => return Some(Next::Event(event)),
            }
            self.clipboard.next(scene, clock_get()).map(Next::Turn)
        }
        /// Let what waits go on before something that it must not come after.
        fn leave(&mut self, scene: &mut Scene, app: &mut Dispatcher<()>) -> Result<()> {
            self.clipboard.leave(scene, app, clock_get())
        }
        /// Call this with an event before the loop acts on it.
        pub(super) fn event(
            &mut self,
            wire: &Wire,
            scene: &mut Scene,
            app: &mut Dispatcher<()>,
        ) -> Result<()> {
            match wire {
                Wire::Focus(f) => {
                    self.views.forget();
                    self.leave(scene, app)?;
                    self.clipboard
                        .focus(f.focused.then_some(f.epoch), scene, clock_get())
                }
                Wire::Activity(a) if a.main_visibility != sumi_proto::window::VISIBLE => {
                    self.views.forget();
                    self.leave(scene, app)?
                }
                Wire::Text(_) => self.clipboard.cancel(scene, clock_get()),
                _ => (),
            }
            Ok(())
        }
        pub(super) fn turn(
            &mut self,
            turn: Turn,
            scene: &mut Scene,
            app: &mut Dispatcher<()>,
        ) -> Result<()> {
            let prepared = app.prepared();
            let act = |turn| self.clipboard.turn(turn, scene, prepared, clock_get());
            match self.views.turn(turn, prepared, act)? {
                Left::Nothing | Left::Dragged | Left::Blind => (),
                // Its place at the top is still there, and the app goes back to it.
                Left::Close if self.sheet.closes() => (),
                Left::Close => app.close(),
                Left::Key(OPEN, g) => {
                    if self.document.is_some()
                        && self.picker.is_none()
                        && scene.takes_document()
                        && let Ok(p) = self.connection.pick_document(&g)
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
                }
                Left::Key(_, g) => {
                    if !self.publishing.busy()
                        && self.picker.is_none()
                        && let Some(export) = self.export.as_ref().and_then(|f| f())
                    {
                        self.views.forget();
                        self.publish(export.into(), &g)
                    }
                }
            }
            Ok(())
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
                self.clipboard.give_up();
            }
            self.session_ending
        }

        pub(super) fn wait(
            &mut self,
            w: &mut Window,
            app: &mut Dispatcher<()>,
            scene: &mut Scene,
            shown: Shown,
            tick: u64,
        ) -> Result<Option<Next>> {
            self.connection.flush_votes(app)?;
            self.describing.expire(clock_get());
            self.finding.expire(clock_get());
            self.say_found();
            // One at a time, so that each finds the window as the one before it left it.
            if let Some(turn) = self.clipboard.next(scene, clock_get()) {
                return Ok(Some(Next::Turn(turn)));
            }
            // Synchronous frame operations may have queued surface events.
            if let Some(event) = w.poll()? {
                return Ok(self.arrived(event, scene));
            }
            if !self.window_armed {
                w.arm(self.port(), WINDOW)?;
                self.window_armed = true;
            }
            // The app has not read the file yet that this window is to show.
            let shown = if self.waiting_document {
                Shown::default()
            } else {
                shown
            };
            let until = w.wake_at().min(self.deadline(app.prepared()));
            let until = until.min(scene.wake_at()).min(tick);
            let Some(key) = self.events.wait(until)? else {
                // Nobody has done anything, so there is time for a search.
                let main = Target::new(scene, self.session, w.identity(), shown);
                self.search(main, app.prepared());
                return Ok(None);
            };
            match key {
                WINDOW => self.window_armed = false,
                PICKER => {
                    if let Some(p) = self.picker.take()
                        && !app.prepared()
                        && let Ok((file, (name, _))) = p.finish()
                    {
                        let read = self.document.as_ref().map(|handle| {
                            move || {
                                use sumi::document::selected::Selected;
                                Selected::read(file, &name).and_then(handle).ok()
                            }
                        });
                        self.clipboard.document(scene, app, clock_get(), read)?;
                    }
                }
                PUBLISH => {
                    if let Some((publication, answer)) = self.publishing.take() {
                        answer.tell(publication.finish().is_ok());
                    }
                }
                LINE => self.line.receive(),
                key if key > LINE && key <= self.extra_key => {
                    if let Some(r) = self.roots.get_mut(&key) {
                        r.armed = false;
                    }
                }
                CLIPBOARD => {
                    let ending = app.prepared();
                    let message = self.clipboard.receive(scene, ending, clock_get());
                    let main = Target::new(scene, self.session, w.identity(), shown);
                    match message {
                        Some(Message::Describe(serial, window, part)) => {
                            let asked = Asked {
                                serial,
                                window,
                                part,
                            };
                            self.describe(asked, main, ending)
                        }
                        Some(Message::Find(serial, window, part, query)) => {
                            let asked = Asked {
                                serial,
                                window,
                                part,
                            };
                            let session = self.session;
                            let more = self.roots.values_mut().map(|r| r.surface.target(session));
                            let windows = std::iter::once(main).chain(more);
                            self.finding.ask(asked, query, windows, ending, clock_get())
                        }
                        Some(message) => self.reader.receive(message),
                        None => {}
                    }
                    if !self.arm_clipboard() {
                        self.clipboard.lost(scene, clock_get())
                    }
                }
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
                                let read = match (&self.document, work.transfer, work.document) {
                                    (Some(handle), Some(file), Some((name, _))) => {
                                        Some(move || {
                                            use sumi::document::selected::Selected;
                                            Selected::read(file, &name).and_then(handle).ok()
                                        })
                                    }
                                    _ => None,
                                };
                                match self.clipboard.document(scene, app, clock_get(), read)? {
                                    Some(true) => sumi::Reply::Handled,
                                    Some(false) => {
                                        if cold {
                                            app.quit();
                                        }
                                        sumi::Reply::Failed
                                    }
                                    None => sumi::Reply::Unsupported,
                                }
                            } else {
                                if work.intent == Intent::Quit {
                                    self.leave(scene, app)?
                                }
                                // The desktop brings it forward after the answer.
                                if work.intent == Intent::Reopen {
                                    self.sheet.asked();
                                    self.sheet.turn(w, clock_get())?;
                                }
                                activate(app, work.intent)
                            };
                            self.connection.complete(work.request, answer)?;
                        }
                        Incoming::Termination(message) => {
                            if !self.clipboard.session(message, scene, app, clock_get())? {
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
        views: Views,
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
                        views,
                        picker: None,
                        export: None,
                        publishing: Saving::default(),
                        extra_key: LINE,
                        roots: Default::default(),
                        move_support: false,
                        clipboard: Clipboard::new(
                            sumi::clipboard::Clipboard::take(session, deadline_after(TIMEOUT))
                                .ok()
                                .flatten(),
                        ),
                        session,
                        describing: Describing::default(),
                        finding: Finding::default(),
                        reader: Reader::default(),
                        sheet: Sheet::default(),
                        line: Line::default(),
                    };
                    if let Some(desktop) = &broker.clipboard.desktop {
                        // Without it nobody asks, and all else works.
                        let _ = desktop.enable_describing();
                        let _ = desktop.enable_finding();
                    }
                    if !broker.arm_clipboard() {
                        broker.clipboard.desktop = None
                    }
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
    mut services: (
        Exports,
        Option<Extra>,
        Option<ExportHandler>,
        Option<background::Prepare>,
        Reader,
        Option<ticking::Tick>,
        Sheet,
        Option<(&'static str, Line)>,
        exporting::Offers,
    ),
) -> Result<()> {
    use sumi::lifecycle::{Dispatcher, Event};
    use sumi_proto::window::{Configure, OFF_DESK, VISIBLE, desktop::chooser::TERMINAL};
    use sumi_window::{Event as Wire, Window};
    let opens = services.1.as_ref().map(|extra| extra.request.clone());
    let views = views::Views::new(opens.unwrap_or_default(), services.8.request());
    let (mut broker, mut win, launch) = guest::start(title, size, document, services.0, views)?;
    if let Some(b) = broker.as_mut() {
        b.export = services.2;
        b.reader = services.4.clone();
        if std::env::var_os("SUMI_SHEET").is_some() {
            services.6.takes_place()
        }
        b.sheet = services.6.clone();
    }
    if let Some((name, line)) = services.7.take() {
        match broker.as_mut() {
            Some(b) => b.take_line(name, line),
            None => line.takes(None),
        }
    }
    let waits = services.3.is_some() || services.5.is_some();
    let mut direct = if broker.is_none() && waits {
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
    let mut visibility = OFF_DESK;
    let mut text = false;
    loop {
        services.8.tell();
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
                    services.4.close();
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
                    services.4.close();
                    return Err(Error::NoWindow);
                }
                _ => (),
            }
        }
        if app.ended() {
            return Ok(());
        }
        if !app.prepared() {
            match &broker {
                Some(broker) => broker.read(),
                None => services.4.turn(0, None),
            }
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
        let rest = services.6.rest(w, sumi_rt::clock_get());
        scene.tick(sumi_rt::clock_get());
        let mut tick = if app.prepared() {
            sumi_rt::WAIT_FOREVER
        } else {
            ticking::turn(&mut services.5, sumi_rt::clock_get())
        }
        .min(rest);
        if let Some(c) = &config
            && !broker.as_ref().is_some_and(|b| b.waiting_document)
        {
            let may = services.6.turn(w, sumi_rt::clock_get());
            tick = tick.min(services.6.wakes());
            let drawn = may.and_then(|may| match may {
                true => draw::draw(w, &mut scene, c, active, &mut redraw, &mut text),
                false => Ok(()),
            });
            tick = tick.min(services.6.gives_back(w, redraw, sumi_rt::clock_get()));
            if let Err(error) = drawn {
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
        if services.8.waits() {
            tick = 0
        }
        let event = if let Some(broker) = &mut broker {
            let shown = describing::Shown::new(config.as_ref(), visibility, false);
            match broker.wait(w, &mut app, &mut scene, shown, tick) {
                Ok(None) => continue,
                Ok(Some(guest::Next::Turn(turn))) => {
                    broker.turn(turn, &mut scene, &mut app)?;
                    continue;
                }
                Ok(Some(guest::Next::Event(event))) => Ok(event),
                Err(_) if !w.connected() && broker.terminal_after_loss(&mut app) => {
                    continue;
                }
                Err(error) => Err(error),
            }
        } else {
            let told = services.4.deadline(app.prepared()) == 0 || services.8.waits();
            let Some(event) = direct_event(&mut app, || {
                if told {
                    // The app is told something first, and nothing else would end the wait.
                    return Ok(w.poll()?);
                }
                let Some(events) = &mut direct else {
                    return Ok(w.wait_until(scene.wake_at())?);
                };
                if let Some(event) = w.poll()? {
                    return Ok(Some(event));
                }
                if !direct_armed {
                    w.arm(events.port(), 1)?;
                    direct_armed = true;
                }
                let until = w.wake_at().min(scene.wake_at()).min(tick);
                if events.wait(until)?.is_some() {
                    direct_armed = false;
                }
                Ok(None)
            }) else {
                continue;
            };
            Ok(event)
        };
        if let (Some(broker), Ok(wire)) = (&mut broker, &event) {
            broker.event(wire, &mut scene, &mut app)?;
        }
        if let Ok(wire) = &event {
            auxiliary::picture(&mut scene, wire, sumi_rt::clock_get())
        }
        match event {
            Ok(Wire::Configure(c)) => {
                app.configured(&c);
                if config.is_none()
                    && let Some(broker) = &mut broker
                    && services.6.ready_at_once()
                {
                    broker.register(&app)?;
                }
                config = Some(c);
                redraw = true
            }
            Ok(Wire::FrameDone(_)) => {
                app.opened();
                if let Some(broker) = &mut broker
                    && services.6.drawn()
                {
                    broker.register(&app)?;
                }
            }
            Ok(Wire::Redraw | Wire::Discarded(_)) => redraw = true,
            Ok(Wire::Focus(f)) => {
                active = f.focused;
                // `Activity` also knows of the other windows of this application.
                if !w.tracks_activity() {
                    app.focus(active)
                }
                if !active || f.reset {
                    scene.window_focus()
                }
                redraw = true
            }
            Ok(Wire::Activity(a)) => {
                app.activity(&a);
                visibility = a.main_visibility;
                if visibility != VISIBLE {
                    scene.cancel()
                }
                if visibility == OFF_DESK
                    && let Some(broker) = &mut broker
                {
                    broker.describing.hidden(w.identity().1);
                    broker.finding.hidden(w.identity().1)
                }
            }
            Ok(event @ (Wire::Input(_) | Wire::Ordered(_))) => {
                auxiliary::input(&mut scene, event, app.prepared())?
            }
            Ok(Wire::Sheet { position, height }) => {
                services.6.event(position, height);
                redraw = true
            }
            Ok(Wire::Shortcut(q)) if q.action == TERMINAL => services.6.terminal(),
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

/// What became of the last press of a batch.
#[cfg(any(test, target_os = "sumi"))]
#[derive(Default)]
struct LastPress {
    /// It did nothing: it came behind a lost paste, or before a dialog that the person had not seen.
    left_out: bool,
    /// The desktop may be asked for what it stands for. In a menu it stands for nothing.
    asks: bool,
}
#[cfg(any(test, target_os = "sumi"))]
impl Scene {
    fn dispatch_input(
        &mut self,
        events: Vec<sumi_proto::window::LocalInput>,
        edits: Vec<sumi_proto::window::Edit>,
    ) -> Result<()> {
        let look = self.look_at(&events);
        self.dispatch_seen(events, edits, look)?;
        Ok(())
    }
    /// A person presses what the last picture shows, whatever the input before that changes.
    fn look_at(&self, events: &[sumi_proto::window::LocalInput]) -> seen::Look {
        let look = |e: &sumi_proto::window::LocalInput| {
            let (x, y) = e
                .position
                .filter(|_| e.kind == sumi_proto::window::BUTTON)?;
            // A release still ends what was pressed.
            Some(if e.value != 0 && self.under_strip((x, y)) {
                seen::Seen::nothing((x, y))
            } else {
                self.look(x, y)
            })
        };
        seen::Look {
            seen: events.iter().map(look).collect(),
            rows: self.tree.on_screen(),
            last: None,
            pastes: false,
        }
    }
    /// The same for input that had to wait, with what the person saw when it came.
    fn dispatch_seen(
        &mut self,
        events: Vec<sumi_proto::window::LocalInput>,
        edits: Vec<sumi_proto::window::Edit>,
        look: seen::Look,
    ) -> Result<LastPress> {
        use sumi_proto::window::{KEY, LocalInput};
        self.tree.look_at(look.rows);
        // More of a held Super+V does nothing. Another key would act before the text is there, and so
        // would the V alone, if Super was let go.
        let acts = |e: &LocalInput| {
            let repeat = e.kind == KEY && e.value == 2 && e.code < 0xe0;
            is_press(e) || repeat && (e.code, e.mods) != (clipboard::PASTE, keys::SUPER)
        };
        let proven = events.iter().rposition(acts).filter(|_| look.pastes);
        let done = self.dispatch(events, edits, &look.seen, look.last, proven);
        self.tree.look_at(Default::default());
        self.pressed = None;
        done
    }
    /// Whether a dialog is open that is newer than this element.
    fn asks_since(&mut self, last: Id) -> bool {
        self.renew().is_ok() && self.controls.dialog.is_some_and(|dialog| dialog > last)
    }
    fn text_owner(&mut self) -> TextOwner {
        match self.renew_to_type(|v| v.text_handler.is_some()) {
            Ok(()) => TextOwner::of(self),
            Err(_) => TextOwner::Nobody,
        }
    }
    /// What the text of a key is for `owner`, who takes it now. `windowd` does not know who that is, so
    /// it gives the next letter the accent of a dead key also if somebody else had that key, or nobody.
    /// The letter is whole then, and a key that would only have ended the accent is a plain one.
    fn own_edit(
        &mut self,
        owner: TextOwner,
        mut edit: sumi_proto::window::Edit,
    ) -> Option<sumi_proto::window::Edit> {
        use sumi_proto::window::{COMMIT_TEXT, PREEDIT, unaccented};
        if edit.kind == PREEDIT {
            self.accent = Some(owner)
        } else if self.accent.take() == Some(TextOwner::Nobody) {
            if edit.kind != COMMIT_TEXT {
                return None;
            }
            edit.text = unaccented(&edit.text)
        }
        (owner != TextOwner::Nobody).then_some(edit)
    }
    // A single batch can hold printable characters, pointer changes and Enter.
    // The wire decoder checks that edit indices are unique and increasing.
    fn dispatch(
        &mut self,
        events: Vec<sumi_proto::window::LocalInput>,
        edits: Vec<sumi_proto::window::Edit>,
        seen: &[Option<seen::Seen>],
        last: Option<Id>,
        proven: Option<usize>,
    ) -> Result<LastPress> {
        use sumi_proto::window::{BUTTON, COMMIT_TEXT, KEY, MOTION, PREEDIT, SCROLL};
        // As in the terminal.
        const WHEEL_LINES: i32 = 3;
        let mut edits = edits.into_iter().peekable();
        let mut last_press = LastPress::default();
        // The last press was a copy or a cut, and its proof can still come.
        let mut copies = false;
        let now = events.last().map_or(0, |e| e.time_ns);
        for (i, e) in events.into_iter().enumerate() {
            self.pressed = Some(e.time_ns);
            let edit = edits.next_if(|edit| usize::from(edit.index) == i);
            // A release only ends what was pressed before.
            let press = matches!(e.kind, KEY | BUTTON) && e.value > 0;
            let dropped = press && last.is_some_and(|last| self.asks_since(last));
            // Of what came before the loss, also if that was a key of this batch.
            let behind = press && self.is_behind(&e);
            let left_out_before = e.kind == KEY && e.value == 2 && self.out.contains(&e.code);
            if e.kind == KEY && e.value == 1 {
                self.out.retain(|code| *code != e.code)
            }
            if is_press(&e) {
                let pastes = e.kind == KEY && (e.code, e.mods) == (clipboard::PASTE, keys::SUPER);
                // Something may stand behind it, or this window has no clipboard.
                let unproven = pastes && proven.is_none_or(|last| i < last);
                // The batch can have opened or closed the menu before this press.
                let in_menu = self.popup.is_some();
                last_press = LastPress {
                    left_out: false,
                    asks: !in_menu && !unproven,
                };
                // Its proof is for this press now.
                if std::mem::take(&mut copies) {
                    self.copy_lost(e.time_ns)
                }
                if unproven && !in_menu {
                    self.paste_lost()
                }
                copies = !in_menu && clipboard::copies(&e)
            }
            if e.ends_composition() {
                self.accent = None
            }
            let astray = !dropped && press && self.goes_nowhere(&e);
            let edit = edit.and_then(|edit| {
                let owner = if dropped || astray || self.presses_label(e.code) {
                    TextOwner::Nobody
                } else {
                    self.text_owner()
                };
                self.own_edit(owner, edit)
            });
            if e.kind == BUTTON && press && e.position.is_some_and(|at| self.under_strip(at)) {
                self.strip_clicked(e.time_ns)
            }
            if dropped {
                last_press.left_out |= is_press(&e);
                continue;
            }
            if astray {
                last_press.left_out |= is_press(&e);
                self.leave_out(e.code);
                continue;
            }
            // Without somebody to take the text it is a key as any other.
            if let Some(edit) = edit {
                if e.kind == KEY
                    && e.value > 0
                    && !behind
                    && self.text_uses(e.code, e.mods, e.value != 1)
                {
                    continue;
                }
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
                    if edit.kind == PREEDIT {
                        self.go_to_type();
                    }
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
            if left_out_before || behind && !self.only_types(&e, seen[i].as_ref()) {
                last_press.left_out |= is_press(&e);
                if e.kind == KEY {
                    self.leave_out(e.code)
                }
                if e.kind == BUTTON {
                    // As at any press: what is still held has lost its release.
                    self.held = None;
                    self.held_second = None;
                    self.tree.unpress()
                }
                continue;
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
        // This window has no clipboard.
        if copies && proven.is_none() {
            self.copy_lost(now)
        }
        Ok(last_press)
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
    use sumi_proto::{screen::mods::SUPER, window::KEY};
    if let Some(e) = events.iter().rev().find(|e| is_press(e)) {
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
