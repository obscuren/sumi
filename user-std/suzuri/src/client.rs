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
use sumi_config::session_view::{TERMINAL_ID, terminal_id};
use sumi_exchange::{
    semantics::Surface,
    wire::{Message, channel},
};
use sumi_proto::{
    app::{Intent, Reply},
    window::{
        admission::{Evidence, Purpose},
        *,
    },
};
use sumi_rt::{
    Error, Handle, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, channel_write, clock_get,
    deadline_after, handle_duplicate, job_kill, port_create, random_get, wait_async,
};
use sumi_window::{Event, Window, hold::Input};
use suzuri::{
    Pane, Shortcut,
    describe::{Asked, Describing, Shown},
    drag::Drag,
    outbox::Outbox,
    requests::{Request, Requests, Takes, loses_copy},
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
        let mut random = [0; 8];
        // Never the number of the terminal that this one may have been started in.
        match random_get(&mut random) {
            Ok(()) => cmd.env(TERMINAL_ID, terminal_id(random)),
            Err(_) => cmd.env_remove(TERMINAL_ID),
        };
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
    drag: Drag,
    out: Outbox,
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
            drag: Drag::default(),
            out: Outbox::default(),
        })
    }
    /// Only a channel that is gone is an error. If it is full, this goes later.
    fn send(&mut self, m: Message) -> Result<(), Error> {
        self.out.push(m);
        self.flush()
    }
    fn answer(&mut self, m: Message, refusal: Message) -> Result<(), Error> {
        self.out.answer(m, refusal);
        self.flush()
    }
    fn flush(&mut self) -> Result<(), Error> {
        let to = raw(&self.channel);
        self.out.flush(clock_get(), |m| {
            channel_write(to, &m.encode().map_err(bad)?, &[])
        })
    }
    fn gesture(&mut self, g: Gesture, p: &Pane, tty: &Tty) -> Result<(), Error> {
        match self.action.take() {
            Some(Shortcut::Drag) if self.out.has_room() => {
                let Some(text) = p.selected(&tty.term).filter(|s| !s.is_empty()) else {
                    return Ok(());
                };
                let press = Evidence {
                    purpose: Purpose::Drag,
                    epoch: g.epoch,
                    serial: g.serial,
                };
                let m = self.drag.start(press, text);
                self.send(m)
            }
            Some(Shortcut::Copy) => match p.selected(&tty.term) {
                Some(text) => self.ask(Purpose::Copy, g, Some(text)),
                None => {
                    self.requests.nothing_copied(clock_get());
                    Ok(())
                }
            },
            Some(Shortcut::Middle) if self.primary => self.ask(Purpose::Primary, g, None),
            Some(Shortcut::Paste) => self.ask(Purpose::Paste, g, None),
            _ => Ok(()),
        }
    }
    /// No proof comes for the last press any more.
    fn unproved(&mut self) {
        if self.action.take() == Some(Shortcut::Copy) {
            self.requests.nothing_copied(clock_get())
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
        let rest = self.drag.cancel();
        self.tell(rest)
    }
    fn tell(&mut self, what: impl IntoIterator<Item = Message>) -> Result<(), Error> {
        what.into_iter().try_for_each(|m| self.send(m))
    }
    fn insert(&mut self, text: &str, p: &mut Pane, tty: &mut Tty) -> bool {
        let out = p.paste(&mut tty.term, &mut tty.jobs, text);
        out.map(|out| tty.apply(out)).is_some()
    }
    /// `mine`: the terminal is up, and no program has borrowed its screen. If the desktop asks
    /// what is in the window, that is for the caller.
    fn receive(&mut self, mine: bool, p: &mut Pane, tty: &mut Tty) -> Result<Option<Asked>, Error> {
        use Message::*;
        let enabled = mine && !self.requests.frozen();
        let (_, m) = channel::receive(raw(&self.channel), Some(self.issuer), deadline_after(WAIT))
            .map_err(bad)?;
        match m {
            Describe(serial, window, part) => {
                return Ok(Some(Asked {
                    serial,
                    window,
                    part,
                }));
            }
            Preview(on) => p.preview(on && enabled),
            FetchSelection(serial, id) => {
                let m = if enabled {
                    self.drag.fetch(serial, id)
                } else {
                    Refused(id)
                };
                self.answer(m, Refused(id))?
            }
            DragCancelled(serial) => self.drag.ended(serial),
            DropText(id, text) => {
                p.preview(false);
                let taken = enabled && self.insert(&text, p, tty);
                self.answer(if taken { Accepted(id) } else { Cancelled }, Cancelled)?
            }
            Primary(on) => {
                self.primary = on;
                self.selection = None
            }
            FetchPrimary(id, v) => {
                let current = self.primary && self.version == v;
                let text = self.selection.clone().filter(|_| current);
                self.answer(text.map_or(Denied, |s| Data(id, s)), Denied)?
            }
            Fetch(id) => {
                let text = self.offer.clone();
                self.answer(text.map_or(Denied, |s| Data(id, s)), Denied)?
            }
            Offered(_) => {
                self.requests.copied();
                self.offer = self.proposed.take()
            }
            Insert(id, s) => {
                let wanted = self.requests.answered();
                let taken = wanted
                    && mine
                    && if self.requests.frozen() {
                        let takes = p.takes(&tty.term, &tty.jobs, &s);
                        if takes {
                            self.requests.keep(s)
                        }
                        takes
                    } else {
                        self.insert(&s, p, tty)
                    };
                if wanted {
                    self.requests.took(taken, clock_get())
                }
                self.answer(if taken { Accepted(id) } else { Cancelled }, Cancelled)?
            }
            Cancelled | Denied => {
                self.requests.refused(clock_get());
                self.proposed = None
            }
            _ => return Err(Error::Invalid),
        }
        let next = self.requests.again(clock_get());
        self.request(next)?;
        Ok(None)
    }
    /// Says something about the window. If there is no room for it, the desktop hears nothing and
    /// gives up, and after eight such questions in a row it would not ask this app again. It must not
    /// wait here: until it is read the window can be hidden.
    fn say(&self, m: &Message) {
        let _ = channel::send(raw(&self.channel), m);
    }
    /// All input from the window that need not wait.
    fn drain(
        &mut self,
        scale: i32,
        loans: &mut loan::Host,
        pane: &mut Pane,
        tty: &mut Tty,
    ) -> Result<(), Error> {
        if let Some(text) = self.requests.kept() {
            let taken = self.insert(&text, pane, tty);
            self.requests.took(taken, clock_get())
        }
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
        if self.requests.news() {
            eprintln!("Suzuri: a paste got no text, and what was typed behind it is left out")
        }
        let rest = self.drag.settle();
        self.tell(rest)?;
        self.flush()
    }
    fn input(
        &mut self,
        input: Input,
        scale: i32,
        loans: &mut loan::Host,
        pane: &mut Pane,
        tty: &mut Tty,
    ) -> Result<(), Error> {
        let (mut events, mut edits) = match input {
            Input::Gesture(g) => return self.gesture(g, pane, tty),
            Input::Batch(b) => (b.events, b.edits),
        };
        self.unproved();
        if loans.active() {
            loans.input(&events, tty, pane);
            return Ok(());
        }
        if loses_copy(&events) {
            self.requests.nothing_copied(clock_get())
        }
        for k in &mut events {
            if let Some((x, y)) = &mut k.position {
                *x = x.saturating_mul(scale);
                *y = y.saturating_mul(scale)
            }
        }
        let news: Vec<_> = self.drag.input(&mut events, &mut edits).collect();
        self.tell(news)?;
        let (out, action) = pane.input(&mut tty.term, &mut tty.jobs, &events, &edits);
        tty.apply(out);
        if action == Some(Shortcut::Select)
            && self.primary
            && self.out.has_room()
            && let Some(s) = pane.selected(&tty.term)
        {
            self.version = self.version.checked_add(1).ok_or(Error::Invalid)?;
            self.selection = Some(s);
            self.send(Message::Selected(self.version))?;
        }
        if action == Some(Shortcut::Paste) || (action == Some(Shortcut::Middle) && self.primary) {
            self.requests.pressed()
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
    let session = start.generation;
    let mut clip = Clipboard::new(session)?;
    let program = std::env::var("SUMI_TERMINAL_PROGRAM").ok();
    if program.is_none() {
        clip.say(&Message::Describes)
    }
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
    let (generation, window) = win.identity();
    let mut shown = Shown {
        surface: Surface {
            session,
            generation,
            window,
        },
        size: None,
        visible: false,
        ending: false,
    };
    let mut describing = Describing::default();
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
            let takes = Takes {
                ready,
                prepared: app.prepared(),
                focus,
                lent: loans.active(),
                primary: clip.primary,
            };
            match e {
                Event::Configure(c) => {
                    app.configured(&c);
                    scale = i32::from(c.scale);
                    shown.size = Some((c.width, c.height));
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
                    shown.visible = a.main_visibility == VISIBLE;
                }
                Event::Focus(f) => {
                    if !win.tracks_activity() {
                        app.focus(f.focused)
                    }
                    clip.requests.leave(clock_get());
                    clip.drain(scale, &mut loans, &mut pane, &mut tty)?;
                    focus = f.focused.then_some(f.epoch);
                    clip.unproved();
                    clip.cancel_drag()?;
                    pane.preview(false);
                    pane.focus(&tty.term);
                    blink = true;
                    next = deadline_after(BLINK);
                    pane.cursor(f.focused);
                    loans.focus(f.focused, &mut tty, &mut pane);
                }
                Event::Input(WindowInput { epoch, events }) => {
                    let edits = Vec::new();
                    let b = OrderedInput {
                        epoch,
                        events,
                        edits,
                    };
                    clip.requests.window(Input::Batch(b), takes)
                }
                Event::Ordered(b) => clip.requests.window(Input::Batch(b), takes),
                Event::Gesture(g) => clip.requests.window(Input::Gesture(g), takes),
                Event::FrameDone(d) => {
                    clip.requests.strip.ended(true, clock_get());
                    loans.shown(d.commit, &mut tty, &mut pane);
                    if !visible {
                        app.opened();
                        visible = true
                    }
                }
                Event::Redraw => pane.invalidate(),
                Event::Discarded(_) => {
                    clip.requests.strip.ended(false, clock_get());
                    pane.invalidate()
                }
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
            let asked = clip.receive(!loans.active() && ready, &mut pane, &mut tty)?;
            if let Some(asked) = asked {
                shown.ending = app.prepared();
                let answer = describing.answer(asked, shown, &caption, |hasher| {
                    pane.marked(&mut tty.term, hasher)
                });
                clip.say(&answer)
            }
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
        // Only here. A log-out that goes through is not `prepared` any more, but
        // the loop above has returned then, before what waits can go on.
        if clip.requests.freeze(app.prepared()) {
            clip.drain(scale, &mut loans, &mut pane, &mut tty)?;
            // No release is taken while the terminal is ready to end.
            clip.cancel_drag()?
        }
        connection.flush_votes(&mut app)?;
        if let Some(label) = tty.term.take_title()
            && program.is_none()
        {
            describing.labelled(&label);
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
        clip.requests.tick(clock_get());
        pane.say(clip.requests.says(), clip.requests.strip.changed());
        if pane.needs_frame(&mut tty.term)
            && let Some(serial) = serial
            && win.prepare_single(serial).map_err(bad)?
            && let Some(mut frame) = win.frame()
        {
            let lent = loans.draw(frame.pixels(), &pane)?;
            if !lent {
                pane.paint(&tty.term, frame.pixels()).map_err(bad)?;
            }
            pane.paint_strip(&tty.term, lent, frame.pixels())
                .map_err(bad)?;
            if let Some(id) = frame.offer().map_err(bad)? {
                loans.submitted(id);
                clip.requests.strip.sent(None)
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
            .min(clip.requests.deadline())
            .min(clip.requests.strip_ends())
            .min(clip.out.deadline());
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
