use super::*;
pub struct App {
    name: String,
    window: Option<(String, Scene)>,
}
impl App {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            window: None,
        }
    }
    pub fn window(
        mut self,
        title: impl Into<String>,
        build: impl Fn(&Environment) -> View + 'static,
    ) -> Self {
        self.window = Some((title.into(), Scene::new(build)));
        self
    }
    /// Register an application command before the first view evaluation.
    pub fn command(mut self, spec: Spec) -> std::result::Result<Self, Reject> {
        self.window
            .as_mut()
            .ok_or(Reject::Invalid)?
            .1
            .register(spec)?;
        Ok(self)
    }
    pub fn run(self) -> Result<()> {
        let (title, scene) = self.window.ok_or(Error::NoWindow)?;
        let title = if title.is_empty() { self.name } else { title };
        #[cfg(target_os = "sumi")]
        {
            run(&title, scene)
        }
        #[cfg(not(target_os = "sumi"))]
        {
            let _ = (title, scene);
            Err(Error::Host)
        }
    }
}

impl Scene {
    pub fn key(&mut self, code: u16, modifiers: u16, repeat: bool) {
        use sumi_proto::screen::mods;
        if self.closed {
            return;
        }
        let shift = modifiers & mods::SHIFT != 0;
        if self.popup.is_some() {
            use MenuKey::*;
            let key = match code {
                0x52 => Up,
                0x51 => Down,
                0x50 => Left,
                0x4f => Right,
                0x4a => Home,
                0x4d => End,
                0x28 if !repeat => Enter,
                0x29 if !repeat => Escape,
                4..=29 => Type((b'a' + code as u8 - 4) as char),
                _ => return,
            };
            let _ = self.menu_key(key);
            return;
        }
        if code == 0x65 || code == 0x43 && shift {
            if !repeat {
                self.keyboard_menu();
            }
            return;
        }
        if modifiers & mods::CTRL != 0 {
            if !repeat {
                let _ = self.shortcut(Shortcut {
                    key: code,
                    modifiers,
                });
            }
            return;
        }
        match code {
            0x2b => {
                self.tree.traverse(shift);
            }
            0x28 | 0x2c if !repeat => {
                if let Some(action) = self
                    .focused()
                    .and_then(|id| self.controls.views.get(&id)?.click.as_ref())
                {
                    action()
                }
            }
            0x52 | 0x51 => {
                if let Some(id) = self.focused()
                    && let Some(row) = self.tree.choose(code == 0x52)
                    && let Some(selection) = &self.controls.views[&id].selected
                {
                    selection.set(vec![row])
                }
            }
            _ => {
                let edit = match code {
                    0x2a => Edit::Backspace,
                    0x4c => Edit::Delete,
                    0x50 => Edit::Move(Direction::Left, shift),
                    0x4f => Edit::Move(Direction::Right, shift),
                    0x4a => Edit::Move(Direction::Home, shift),
                    0x4d => Edit::Move(Direction::End, shift),
                    _ => return,
                };
                let _ = self.edit(edit);
            }
        }
    }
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

#[cfg(target_os = "sumi")]
mod guest {
    use super::*;
    use std::os::sumi::{
        handle::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
        startup,
    };
    use sumi::{
        Intent,
        lifecycle::{
            Dispatcher, Launch,
            activation::{Connection, Incoming},
        },
    };
    use sumi_rt::{
        Handle, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, deadline_after, port_create,
        port_wait, wait_async,
    };
    use sumi_window::{Event as Wire, Window};

    const WINDOW: u64 = 1;
    const APPLICATION: u64 = 2;
    const TIMEOUT: u64 = 10_000_000_000;

    impl From<sumi_rt::Error> for Error {
        fn from(error: sumi_rt::Error) -> Self {
            Self::Platform(sumi_proto::from_error(error))
        }
    }

    pub(super) struct Broker {
        connection: Connection,
        port: OwnedHandle,
        window_armed: bool,
    }

    impl Broker {
        fn port(&self) -> Handle {
            Handle(self.port.as_raw_handle())
        }

        pub(super) fn register(&mut self, app: &Dispatcher<()>) -> Result<()> {
            self.connection.register(
                app,
                Intent::Launch.bit() | Intent::Reopen.bit() | Intent::Quit.bit(),
            )?;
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

        pub(super) fn wait(
            &mut self,
            w: &mut Window,
            app: &mut Dispatcher<()>,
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
            match port_wait(self.port(), WAIT_FOREVER)?.key {
                WINDOW => self.window_armed = false,
                APPLICATION => {
                    match self.connection.incoming(deadline_after(TIMEOUT))? {
                        Incoming::Work(work) => {
                            let answer = activate(app, work.intent);
                            self.connection.complete(work.request, answer)?;
                        }
                        Incoming::Termination(message) => {
                            if !app.session_message(message) {
                                return Err(Error::Platform(sumi_proto::BAD_MESSAGE));
                            }
                        }
                    }
                    self.arm()?;
                }
                _ => return Err(Error::Platform(sumi_proto::BAD_MESSAGE)),
            }
            Ok(None)
        }
    }

    pub(super) fn start(title: &str) -> Result<(Option<Broker>, Option<Window>, Launch)> {
        Ok(
            match (startup::take("application"), startup::take("window")) {
                (Some(endpoint), Some(surface)) => {
                    let (connection, mut launch) =
                        Connection::start(endpoint, 0, deadline_after(TIMEOUT))?;
                    let window =
                        Window::connect(Handle(surface.into_raw_handle()), title, 400, 200)?;
                    let (generation, id) = window.identity();
                    // The broker session remains in launch.instance. Windowd
                    // assigns its own generation for surface activity.
                    launch.generation = generation;
                    launch.window = id;
                    // SAFETY: port_create returns a fresh owned port.
                    let port = unsafe { OwnedHandle::from_raw_handle(port_create()?.0) };
                    (
                        Some(Broker {
                            connection,
                            port,
                            window_armed: false,
                        }),
                        Some(window),
                        launch,
                    )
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

#[cfg(target_os = "sumi")]
fn run(title: &str, mut scene: Scene) -> Result<()> {
    use sumi::lifecycle::{Dispatcher, Event};
    use sumi_proto::window::{BUTTON, COMMIT_TEXT, Configure, KEY, MOTION, PREEDIT, VISIBLE};
    use sumi_window::{Event as Wire, Window};
    let (mut broker, mut win, launch) = guest::start(title)?;
    let mut app = Dispatcher::<()>::new(launch);
    let mut config: Option<Configure> = None;
    let mut redraw = false;
    let mut active = false;
    let mut text = false;
    loop {
        while let Some(event) = app.poll() {
            app.default_action(&event);
            match event {
                Event::DidFinishLaunching(_) if broker.is_none() => {
                    let w = Window::direct(title, 400, 200)?;
                    let (generation, id) = w.identity();
                    if !app.attach_direct(generation, id) {
                        return Err(Error::NoWindow);
                    }
                    win = Some(w);
                }
                Event::WillClose => {
                    scene.close();
                    win.take().ok_or(Error::NoWindow)?.destroy()?;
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
        let w = win.as_mut().ok_or(Error::NoWindow)?;
        if let Some(c) = &config {
            redraw |= scene.update(c.width, c.height, c.scale)?;
            let wants = active
                && scene.popup.is_none()
                && scene
                    .focused()
                    .is_some_and(|id| scene.tree.value(id).is_some());
            if wants != text && w.input_supported() {
                w.set_text_input(wants)?;
                text = wants
            }
            if redraw
                && w.prepare_single(c.serial)?
                && let Some(mut frame) = w.frame()
            {
                let width = c.width * u32::from(c.scale);
                let mut canvas = Canvas::new(
                    frame.pixels(),
                    width,
                    c.height * u32::from(c.scale),
                    width as usize,
                    c.scale,
                    sumi_gfx::Format::Opaque,
                )
                .map_err(|_| Error::NoWindow)?;
                scene.paint(&mut canvas, active)?;
                frame.commit()?;
                redraw = false;
            }
        }
        let event = if let Some(broker) = &mut broker {
            match broker.wait(w, &mut app) {
                Ok(None) => continue,
                Ok(Some(event)) => Ok(event),
                Err(error) => Err(error),
            }
        } else {
            w.wait().map_err(Error::from)
        };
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
            Ok(Wire::Input(batch)) if !app.prepared() => {
                for e in batch.events {
                    match (e.kind, e.position) {
                        (KEY, _) if e.value > 0 => scene.key(e.code, e.mods, e.value != 1),
                        (BUTTON, Some((x, y))) if matches!(e.code, 1 | 2) => {
                            scene.pointer(x, y, e.code == 2, e.value != 0)?
                        }
                        (MOTION, Some((x, y))) => scene.motion(x, y),
                        _ => (),
                    }
                }
            }
            Ok(Wire::Text(t)) if !app.prepared() && scene.popup.is_none() => {
                for e in t.edits {
                    let _ = scene.edit(match e.kind {
                        COMMIT_TEXT => Edit::Insert(&e.text),
                        PREEDIT => Edit::Preedit(&e.text),
                        _ => Edit::Preedit(""),
                    });
                }
            }
            Ok(Wire::Close) => app.close(),
            Err(_) => app.lost(),
            _ => (),
        }
    }
}
