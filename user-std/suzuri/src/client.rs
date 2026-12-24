//! One port multiplexes the window, lifecycle, clipboard, child process
//! and all terminal streams. Each channel has exactly one reader.
use consoled::session::{JOB_KEYS, KEY_SESSION, Tty};
use std::{
    os::sumi::{
        handle::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
        process::{ChildExt, CommandExt},
        startup,
    },
    process::{Child, Command, Stdio},
};
use sumi_app::{
    Dispatcher,
    activation::{Connection, Incoming},
};
use sumi_exchange::wire::{Message, channel};
use sumi_proto::{
    app::{Intent, Reply},
    window::{
        admission::{Evidence, Purpose},
        *,
    },
};
use sumi_rt::{
    Error, Handle, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, clock_get, deadline_after,
    handle_duplicate, job_kill, port_create, wait_async,
};
use sumi_window::{Event, Window, hold::Input};
use suzuri::{
    Pane, Shortcut,
    drag::{Drag, Tell},
    requests::{Request, Requests},
};
mod loan;
const WINDOW: u64 = 1;
const APP: u64 = 3;
const CHILD: u64 = 4;
const CLIP: u64 = 5;
const BLINK: u64 = 530_000_000;
const WAIT: u64 = 10_000_000_000;
fn bad<T>(_: T) -> Error {
    Error::Invalid
}
fn raw(h: &OwnedHandle) -> Handle {
    Handle(h.as_raw_handle())
}
fn own(h: Handle) -> OwnedHandle {
    // SAFETY: caller transfers a freshly returned live handle.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}
fn take(name: &str) -> Result<OwnedHandle, Error> {
    startup::take(name).ok_or(Error::Invalid)
}

struct Shell {
    job: OwnedHandle,
    child: Child,
    // A standalone client only owns the foreground job connection. Keep the
    // session peer here so dropping unused C startup handles cannot hang it up.
    _session: Option<OwnedHandle>,
}
impl Drop for Shell {
    fn drop(&mut self) {
        let _ = job_kill(raw(&self.job));
    }
}
impl Shell {
    fn launch(tty: &mut Tty, program: Option<&str>) -> Result<Self, Error> {
        let job = take("shell-job")?;
        let dup = || handle_duplicate(raw(&job), sumi_abi::JOB_RIGHTS).map(own);
        let (n, ends) = tty.shell().map_err(bad)?;
        let [session, input, output, error, command] = ends.map(own);
        let mut cmd = Command::new(program.unwrap_or("/bin/fude"));
        let home = std::env::var("HOME").map_err(bad)?;
        cmd.current_dir(home)
            .env("SUMI_TTY_JOB", n.to_string())
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("SHELL", "/bin/fude")
            .env("PATH", sumi_config::session_view::COMMAND_PATH)
            .env("EDITOR", "kibi")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .terminal(0b111)
            .session(None)
            .handle("tty:job", command)
            .handle("fd:0", input)
            .handle("fd:1", output)
            .handle("fd:2", error)
            .job(dup()?);
        let session = if program.is_none() {
            cmd.env("SUMI_SUZURI_TITLE", "1").handle("tty", session);
            cmd.handle("job", dup()?);
            if let Some(issuer) = startup::take("direct-issuer") {
                cmd.handle("direct-issuer", issuer);
            }
            if let Some(commands) = startup::take("app-issuer") {
                cmd.handle("app-issuer", commands);
            }
            if let Some(line) = startup::take("editor-draft") {
                cmd.handle("editor-draft", line);
            }
            None
        } else {
            Some(session)
        };
        let child = cmd.spawn().map_err(bad)?;
        let shell = Self {
            job,
            child,
            _session: session,
        };
        wait_async(Handle(shell.child.process()), SIG_EXITED, tty.port, CHILD)?;
        Ok(shell)
    }
}

struct Clipboard {
    channel: OwnedHandle,
    issuer: sumi_proto::Stamp,
    action: Option<Shortcut>,
    offer: Option<String>,
    primary: bool,
    version: u64,
    selection: Option<String>,
    proposed: Option<String>,
    requests: Requests,
    drag: Option<String>,
    button: Drag,
}
impl Clipboard {
    fn new(session: u64) -> Result<Self, Error> {
        let h = take("exchange")?;
        let (issuer, m) = channel::receive(raw(&h), None, deadline_after(WAIT)).map_err(bad)?;
        if m != Message::Start(session) {
            return Err(Error::AccessDenied);
        }
        Ok(Self {
            channel: h,
            issuer,
            action: None,
            offer: None,
            primary: false,
            version: 0,
            selection: None,
            proposed: None,
            requests: Requests::default(),
            drag: None,
            button: Drag::default(),
        })
    }
    fn send(&self, m: Message) -> Result<(), Error> {
        channel::send(raw(&self.channel), &m).map_err(bad)
    }
    fn gesture(&mut self, g: Gesture, p: &Pane, tty: &Tty) -> Result<(), Error> {
        match self.action.take() {
            Some(Shortcut::Drag) => {
                let Some(text) = p.selected(&tty.term).filter(|s| !s.is_empty()) else {
                    return Ok(());
                };
                self.drag = Some(text);
                self.button.start();
                // Only a refusal is answered, so nothing waits for it.
                self.send(Message::Input(Evidence {
                    purpose: Purpose::Drag,
                    epoch: g.epoch,
                    serial: g.serial,
                }))
            }
            Some(Shortcut::Copy) => match p.selected(&tty.term) {
                Some(text) => self.ask(Purpose::Copy, g, Some(text)),
                None => Ok(()),
            },
            Some(Shortcut::Middle) if self.primary => self.ask(Purpose::Primary, g, None),
            Some(Shortcut::Paste) => self.ask(Purpose::Paste, g, None),
            _ => Ok(()),
        }
    }
    fn ask(&mut self, purpose: Purpose, g: Gesture, text: Option<String>) -> Result<(), Error> {
        let request = self.requests.ask(purpose, g, text, clock_get());
        self.request(request)
    }
    fn request(&mut self, r: Option<Request>) -> Result<(), Error> {
        let Some(r) = r else { return Ok(()) };
        if r.text.is_some() {
            self.proposed = r.text
        }
        self.send(Message::Input(r.evidence))
    }
    fn cancel_drag(&mut self) -> Result<(), Error> {
        self.button.end();
        if self.drag.take().is_some() {
            self.send(Message::DragCancel)?
        }
        Ok(())
    }
    fn tell(&mut self, what: impl IntoIterator<Item = Tell>) -> Result<(), Error> {
        for t in what {
            match t {
                // It only says that there was motion, and there will be more, or
                // the release. So one is left out if the channel is full. If
                // that is closed, `receive` learns it.
                Tell::Motion => {
                    let _ = self.send(Message::DragMotion);
                }
                Tell::Release => self.send(Message::DragRelease)?,
                Tell::Cancel => self.cancel_drag()?,
            }
        }
        Ok(())
    }
    fn receive(
        &mut self,
        enabled: bool,
        focus: Option<u64>,
        p: &mut Pane,
        tty: &mut Tty,
    ) -> Result<(), Error> {
        use Message::*;
        let (_, m) = channel::receive(raw(&self.channel), Some(self.issuer), deadline_after(WAIT))
            .map_err(bad)?;
        match m {
            Preview(on) => p.preview(on && enabled),
            FetchDrag(id) => {
                if enabled
                    && !self.button.held()
                    && let Some(data) = self.drag.take()
                {
                    self.send(Data(id, data))?
                } else {
                    self.send(Denied)?
                }
            }
            DropText(id, text) => {
                p.preview(false);
                if enabled && let Some(out) = p.paste(&mut tty.term, &mut tty.jobs, &text) {
                    tty.apply(out);
                    self.send(Accepted(id))?
                } else {
                    self.send(Cancelled)?
                }
            }
            Primary(on) => {
                self.primary = on;
                self.selection = None
            }
            FetchPrimary(id, v) => {
                if let Some(text) = self
                    .selection
                    .as_ref()
                    .filter(|_| self.primary && self.version == v)
                {
                    self.send(Data(id, text.clone()))?
                } else {
                    self.send(Denied)?
                }
            }
            Fetch(id) => {
                if let Some(s) = &self.offer {
                    self.send(Data(id, s.clone()))?
                } else {
                    self.send(Denied)?
                }
            }
            Offered(_) => {
                self.requests.answered();
                self.offer = self.proposed.take()
            }
            Insert(id, s) => {
                let wanted = self.requests.answered();
                if enabled
                    && wanted.is_some_and(|epoch| Some(epoch) == focus)
                    && let Some(out) = p.paste(&mut tty.term, &mut tty.jobs, &s)
                {
                    tty.apply(out);
                    self.send(Accepted(id))?
                } else {
                    self.send(Cancelled)?
                }
            }
            Cancelled | Denied => {
                self.requests.answered();
                self.proposed = None
            }
            _ => return Err(Error::Invalid),
        }
        let next = self.requests.again(clock_get());
        self.request(next)
    }
    /// All input from the window that need not wait.
    fn drain(
        &mut self,
        scale: i32,
        loans: &mut loan::Host,
        pane: &mut Pane,
        tty: &mut Tty,
    ) -> Result<(), Error> {
        loop {
            let now = clock_get();
            let Some(input) = (if loans.active() {
                self.requests.next_lent(now)
            } else {
                self.requests.next(now)
            }) else {
                break;
            };
            self.input(input, scale, loans, pane, tty)?
        }
        let rest = self.button.settle();
        self.tell(rest)
    }
    fn input(
        &mut self,
        input: Input,
        scale: i32,
        loans: &mut loan::Host,
        pane: &mut Pane,
        tty: &mut Tty,
    ) -> Result<(), Error> {
        let (mut events, edits) = match input {
            Input::Gesture(g) => return self.gesture(g, pane, tty),
            Input::Batch(b) => (b.events, b.edits),
        };
        if loans.active() {
            loans.input(&events, tty, pane);
            self.action = None;
            return Ok(());
        }
        for k in &mut events {
            if let Some((x, y)) = &mut k.position {
                *x = x.saturating_mul(scale);
                *y = y.saturating_mul(scale)
            }
        }
        let cancelling = self.button.held()
            && events
                .iter()
                .any(|e| (e.kind, e.code, e.value) == (KEY, 0x29, 1));
        let news = self.button.input(&events);
        self.tell(news)?;
        if cancelling && edits.is_empty() {
            return Ok(());
        }
        let (out, action) = pane.input(&mut tty.term, &mut tty.jobs, &events, &edits);
        tty.apply(out);
        if action == Some(Shortcut::Select)
            && self.primary
            && let Some(s) = pane.selected(&tty.term)
        {
            self.version = self.version.checked_add(1).ok_or(Error::Invalid)?;
            self.selection = Some(s);
            self.send(Message::Selected(self.version))?;
        }
        self.action = action;
        Ok(())
    }
}
fn arm(h: Handle, port: Handle, key: u64) -> Result<(), Error> {
    wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, port, key)
}

pub fn run() -> Result<(), Error> {
    let (mut connection, start) = Connection::start(take("application")?, 0, deadline_after(WAIT))?;
    let mut clip = Clipboard::new(start.generation)?;
    let program = std::env::var("SUMI_TERMINAL_PROGRAM").ok();
    let title = match program.as_deref() {
        None => "Suzuri — ~",
        Some("/bin/doom") => "Doom",
        Some(_) => return Err(Error::Invalid),
    };
    let mut caption = title.to_owned();
    let mut renamed = None;
    let mut win =
        Window::connect_ordered(Handle(take("window")?.into_raw_handle()), title, 720, 440)
            .map_err(bad)?;
    let start = super::window_launch(start, win.identity());
    let mut app = Dispatcher::<()>::new(start);
    while let Some(e) = app.poll() {
        app.default_action(&e)
    }
    let port = own(port_create()?);
    let port = raw(&port);
    let (mut pane, term) = Pane::new(720, 440).map_err(bad)?;
    let mut tty = Tty::new(port, term, pane.cell_size(), None, false);
    let mut loans = loan::Host::new(&mut tty)?;
    // A foreground pixel borrower must wait until the window actually has
    // focus. An ordinary shell can start in a background or restored window.
    let mut child = if program.is_none() {
        Some(Shell::launch(&mut tty, None)?)
    } else {
        None
    };
    let mut serial = None;
    let mut focus = None;
    let mut ready = false;
    let mut text_input = false;
    let mut visible = false;
    let mut arm_window = true;
    let mut blink = true;
    let mut next = deadline_after(BLINK);
    let mut receive = false;
    let mut scale = 1;
    arm(raw(&clip.channel), port, CLIP)?;
    loop {
        while let Some(e) = win.poll().map_err(bad)? {
            let typing = ready && !app.prepared();
            match e {
                Event::Configure(c) => {
                    app.configured(&c);
                    scale = i32::from(c.scale);
                    if let Some(size) = pane
                        .resize(
                            &mut tty.term,
                            c.width * u32::from(c.scale),
                            c.height * u32::from(c.scale),
                        )
                        .map_err(bad)?
                    {
                        tty.send_resized(size)
                    }
                    serial = Some(c.serial);
                    pane.invalidate();
                }
                Event::Activity(a) => {
                    // Mapped windows on another desktop can be restored
                    // without receiving keyboard focus or a display fence.
                    visible |= app.activity(&a);
                }
                Event::Focus(f) => {
                    if !win.tracks_activity() {
                        app.focus(f.focused)
                    }
                    clip.requests.leave();
                    clip.drain(scale, &mut loans, &mut pane, &mut tty)?;
                    focus = f.focused.then_some(f.epoch);
                    clip.action = None;
                    clip.cancel_drag()?;
                    pane.preview(false);
                    pane.clear();
                    blink = true;
                    next = deadline_after(BLINK);
                    pane.cursor(f.focused);
                    loans.focus(f.focused, &mut tty, &mut pane);
                }
                Event::Input(WindowInput { epoch, events }) if typing && focus == Some(epoch) => {
                    let edits = Vec::new();
                    clip.requests.push(Input::Batch(OrderedInput {
                        epoch,
                        events,
                        edits,
                    }))
                }
                Event::Ordered(v) if typing && focus == Some(v.epoch) => {
                    clip.requests.push(Input::Batch(v))
                }
                Event::Gesture(g) if !app.prepared() && focus == Some(g.epoch) => {
                    clip.requests.push(Input::Gesture(g))
                }
                Event::FrameDone(d) => {
                    loans.shown(d.commit, &mut tty, &mut pane);
                    if !visible {
                        app.opened();
                        visible = true
                    }
                }
                Event::Redraw | Event::Discarded(_) => pane.invalidate(),
                Event::Close => app.close(),
                _ => (),
            }
            clip.drain(scale, &mut loans, &mut pane, &mut tty)?;
        }
        if visible && !ready {
            connection.register(
                &app,
                Intent::Launch.bit()
                    | Intent::Reopen.bit()
                    | Intent::Restore.bit()
                    | Intent::New.bit()
                    | Intent::Quit.bit(),
            )?;
            arm(connection.handle(), port, APP)?;
            ready = true
        }
        if child.is_none() && ready && focus.is_some() && !app.prepared() {
            child = Some(Shell::launch(&mut tty, program.as_deref())?);
        }
        if ready && focus.is_some() && !text_input {
            match win.set_text_input(true) {
                Ok(()) => text_input = true,
                Err(e) if win.not_yet(e) => (),
                Err(e) => return Err(bad(e)),
            }
        }
        if receive {
            receive = false;
            clip.receive(
                !loans.active() && !app.prepared() && ready,
                focus,
                &mut pane,
                &mut tty,
            )?;
            arm(raw(&clip.channel), port, CLIP)?;
        }
        // Also when the answer did not come in time.
        clip.drain(scale, &mut loans, &mut pane, &mut tty)?;
        while let Some(e) = app.poll() {
            match e {
                sumi_app::Event::WillClose => {
                    let _ = win.destroy();
                    app.destroyed();
                    while let Some(e) = app.poll() {
                        app.default_action(&e)
                    }
                    return Ok(());
                }
                sumi_app::Event::WillTerminate => return Ok(()),
                _ => app.default_action(&e),
            }
        }
        connection.flush_votes(&mut app)?;
        if let Some(label) = tty.term.take_title()
            && program.is_none()
        {
            let next = suzuri::caption(&label);
            renamed = (next != caption).then_some(next);
        }
        // A caption that cannot be set now is no reason to end the shell. The
        // next turn tries again, and the blink brings one soon.
        if let Some(next) = renamed.take() {
            let r = win.set_title(&next);
            if win.tried(r).map_err(bad)? {
                caption = next;
            } else {
                renamed = Some(next);
            }
        }
        let replies = tty.term.take_replies();
        if !replies.is_empty() {
            let out = tty.jobs.replies(&replies);
            tty.apply(out);
        }
        loans.tick(&mut tty, &mut pane);
        if clock_get() >= next {
            blink = !blink;
            if !loans.active() {
                pane.cursor(blink && focus.is_some());
            }
            next = deadline_after(BLINK);
        }
        if pane.needs_frame(&mut tty.term)
            && let Some(serial) = serial
            && win.prepare_single(serial).map_err(bad)?
            && let Some(mut frame) = win.frame()
        {
            if !loans.draw(frame.pixels(), &pane)? {
                pane.paint(&tty.term, frame.pixels()).map_err(bad)?;
            }
            if let Some(id) = frame.offer().map_err(bad)? {
                loans.submitted(id);
            }
            // If the picture was refused, `Redraw` comes when it can go.
            pane.committed();
            continue;
        }
        if arm_window {
            win.arm(port, WINDOW).map_err(bad)?;
            arm_window = false
        }
        let until = tty
            .term
            .sync_deadline()
            .map(|t| {
                deadline_after(
                    t.saturating_duration_since(std::time::Instant::now())
                        .as_nanos()
                        .min(BLINK as u128) as u64,
                )
            })
            .unwrap_or(next)
            .min(next)
            .min(clip.requests.deadline());
        let Some(packet) = win.wait_port(port, until)? else {
            continue;
        };
        match packet.key {
            WINDOW => arm_window = true,
            KEY_SESSION => {
                tty.session_requests(0);
                if !tty.connected() {
                    app.quit()
                }
            }
            APP => {
                match connection.incoming(deadline_after(WAIT))? {
                    Incoming::Work(mut w) => {
                        if w.intent == Intent::Restore {
                            // Placement is applied by the window server. A
                            // restored terminal always uses a fresh shell.
                            let _state = connection.restore_state(&mut w, deadline_after(WAIT))?;
                        }
                        if w.intent == Intent::Quit {
                            app.quit()
                        }
                        connection.complete(w.request, Reply::Handled)?;
                    }
                    Incoming::Termination(q) => {
                        if !app.session_message(q) {
                            return Err(Error::Invalid);
                        }
                    }
                }
                arm(connection.handle(), port, APP)?;
            }
            loan::HOST => loans.request(&mut tty, &mut pane, focus.is_some() && !app.prepared())?,
            k if (loan::BASE..JOB_KEYS).contains(&k) => loans.signal(k, &mut tty, &mut pane),
            CLIP => receive = true,
            CHILD => {
                if !visible {
                    return Err(Error::Invalid);
                }
                app.quit()
            }
            k if k >= JOB_KEYS => tty.job_packet(k),
            _ => return Err(Error::Invalid),
        }
    }
}
