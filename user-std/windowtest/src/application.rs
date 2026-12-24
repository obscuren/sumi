//! Both entry points use the same event source, main-thread state and paint path.
use sumi_app::{
    Delegate, Dispatcher, Event, Launch, Token, Vote,
    inbox::{Inbox, Wake},
};
use sumi_proto::{BAD_MESSAGE, Status, from_error, window::KEY};
use sumi_rt::{Handle, WAIT_FOREVER, channel_write, deadline_after};
use sumi_window::{Event as WindowEvent, Window};
type Result<T> = std::result::Result<T, Status>;
mod inspector;
enum Message {
    Window(WindowEvent),
    Worker(Completion),
}
enum Completion {
    Started(String),
    Hidden(u32),
    Late,
}
#[derive(Default)]
struct Model {
    draft: String,
    deferred: Option<Token>,
    lost: bool,
    editing: bool,
    preedit: String,
    inserted: String,
    composed: bool,
    try_gesture: bool,
    relative: bool,
    size: (u32, u32),
    serial: u64,
    epoch: Option<u64>,
    exposed: Option<bool>,
    active: bool,
    activations: u32,
    dirty: bool,
    alternate: bool,
    closing: bool,
    terminated: bool,
    worker: bool,
    hidden_completion: Option<u32>,
    leases: u8,
    failed: bool,
    launches: u8,
    inspect: bool,
    toggle_fullscreen: bool,
    full: bool,
    custom: bool,
    change_shape: bool,
    sample: Option<Sample>,
}
// One commit in flight. Time the entire commit-to-FrameDone path, not
// the earlier buffer release or the server's copy acknowledgement.
#[derive(Default)]
struct Sample {
    start: u64,
    times: Vec<u64>,
}
impl Sample {
    // After 32 back-to-back frames the runner snaps or restores the window.
    // Wait for that configure before measuring the final resized commit.
    fn complete(&mut self, h: Handle, (w, height): (u32, u32)) -> Result<bool> {
        let us = (sumi_rt::clock_get() - self.start) / 1000;
        if self.times.len() == 32 {
            report(
                h,
                &format!("resize callback {w}x{height} commit-to-done us={us}"),
            )?;
            return Ok(true);
        }
        self.times.push(us);
        if self.times.len() == 32 {
            self.times.sort_unstable();
            report(
                h,
                &format!(
                    "redraw 32 callbacks {w}x{height} commit-to-done us p50={} p95={}",
                    self.times[15], self.times[30]
                ),
            )?;
        }
        Ok(false)
    }
}
impl Model {
    fn apply(&mut self, event: Event<Message>) {
        match event {
            Event::WillFinishLaunching(_) => self.launches += 1,
            Event::DidFinishLaunching(_) => self.launches += 1,
            Event::Ready => self.failed |= self.launches != 2,
            Event::Source(Message::Worker(result)) => match result {
                Completion::Started(text) => self.worker = text == "complete",
                Completion::Hidden(count) => {
                    if !self.active && self.exposed == Some(false) && self.activations == count {
                        self.hidden_completion = Some(count);
                    }
                }
                Completion::Late => self.failed = true,
            },
            Event::DidResize {
                serial,
                width,
                height,
            } => {
                self.serial = serial;
                self.size = (width, height);
                self.dirty = true;
            }
            Event::DidBecomeActive => {
                self.active = true;
                self.activations += 1;
            }
            Event::DidResignActive => self.active = false,
            Event::FullscreenChanged(_, full) => self.full = full,
            Event::Redraw => self.dirty = true,
            Event::Source(Message::Window(event)) => match event {
                WindowEvent::Input(input) if self.epoch == Some(input.epoch) => {
                    for e in input.events {
                        if e.kind == KEY && e.mods == 0 && e.value == 1 {
                            if e.code == 0x15 && self.sample.is_none() {
                                self.sample = Some(Sample::default());
                                self.dirty = true;
                            }
                            if e.code == 0x11 {
                                self.draft.push('n');
                            }
                            if e.code == 0x0d {
                                self.try_gesture = true;
                            }
                            if e.code == 0x0e {
                                self.relative = true;
                            }
                        }
                        if e.kind == KEY && e.code == 9 && e.value == 1 && e.mods == 0 {
                            self.toggle_fullscreen = true;
                        }
                        if e.kind == KEY && e.code == 0x0a && e.value == 1 && e.mods == 0 {
                            self.change_shape = true;
                        }
                        if e.kind == KEY && e.code == 0x0c && e.value == 1 && e.mods == 0 {
                            self.inspect = true;
                        }
                        if e.kind == KEY && e.code == 4 && e.value == 1 {
                            self.alternate = !self.alternate;
                            self.dirty = true;
                        }
                    }
                }
                WindowEvent::Text(v) if self.epoch == Some(v.epoch) && self.editing => {
                    use sumi_proto::window::*;
                    for e in v.edits {
                        match e.kind {
                            PREEDIT => self.preedit = e.text,
                            CANCEL_TEXT => self.preedit.clear(),
                            COMMIT_TEXT => {
                                self.inserted.push_str(&e.text);
                                self.failed |= self.preedit != "´" || self.inserted != "é";
                                self.preedit.clear();
                                self.composed = true;
                            }
                            _ => self.failed = true,
                        }
                    }
                }
                WindowEvent::Released(_) => {
                    self.failed |= self.leases != 1;
                    self.leases = 0;
                }
                WindowEvent::Discarded(_) => self.dirty = true,
                _ => {}
            },
            Event::WillClose => self.closing = true,
            Event::WillTerminate => self.terminated = true,
            Event::DesktopLost => self.lost = true,
            _ => {}
        }
    }
}
impl Delegate<Message> for Model {
    fn will_finish_launching(&mut self, c: Launch) {
        self.apply(Event::WillFinishLaunching(c))
    }
    fn did_finish_launching(&mut self, c: Launch) {
        self.apply(Event::DidFinishLaunching(c))
    }
    fn notify(&mut self, event: Event<Message>) {
        self.apply(event)
    }
    fn should_close(&mut self, token: Token) -> Vote {
        if self.draft == "n" {
            self.deferred = Some(token);
            return Vote::Defer;
        }
        Vote::Allow
    }
}
fn drain(dispatcher: &mut Dispatcher<Message>, model: &mut Model, delegate: bool) {
    if delegate {
        while dispatcher.dispatch(model) {}
    } else {
        while let Some(event) = dispatcher.poll() {
            dispatcher.default_action(&event);
            model.apply(event);
        }
    }
}
fn report(h: Handle, text: &str) -> Result<()> {
    channel_write(h, text.as_bytes(), &[]).map_err(from_error)
}
fn resume(h: Handle) -> Result<()> {
    let mut b = [0];
    let mut info = sumi_rt::MsgInfo::default();
    sumi_rt::wait_one(
        h,
        sumi_rt::SIG_READABLE | sumi_rt::SIG_PEER_CLOSED,
        deadline_after(6_000_000_000),
    )
    .map_err(from_error)?;
    sumi_rt::channel_read(h, &mut b, &mut [], &mut info).map_err(from_error)?;
    if b != [1] {
        return Err(BAD_MESSAGE);
    }
    Ok(())
}
pub fn run(mut window: Window, h: Handle, mode: u8) -> Result<()> {
    let (generation, id) = window.identity();
    let target = Launch {
        reason: sumi_proto::app::Intent::Direct,
        instance: None,
        generation,
        window: id,
    };
    let (delegate, slow) = (matches!(mode, 4 | 9), mode == 5);
    let mut app = Dispatcher::new(target);
    let mut model = Model::default();
    drain(&mut app, &mut model, delegate);
    report(
        h,
        &format!(
            "{} ready generation={generation} window={id}",
            if delegate {
                "delegate"
            } else if slow {
                "slow"
            } else {
                "loop"
            }
        ),
    )?;
    let (inbox, sender) = Inbox::new().map_err(from_error)?;
    let probe = matches!(mode, 1 | 4);
    let (finish, requests) = std::sync::mpsc::sync_channel(4);
    let worker = std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            sender.send((target, Completion::Started(String::from("complete"))))?;
            if probe {
                while let Ok(request) = requests.recv() {
                    sender.send((target, request))?;
                }
            }
            Ok(())
        })
        .map_err(|_| BAD_MESSAGE)?;
    let mut armed = false;
    let mut hold = slow;
    let mut delayed = false;
    if hold {
        report(h, "hold first")?;
        sumi_rt::wait_async(
            h,
            sumi_rt::SIG_READABLE | sumi_rt::SIG_PEER_CLOSED,
            inbox.port(),
            2,
        )
        .map_err(from_error)?;
    }
    let mut child: Option<inspector::Inspector> = None;
    loop {
        if std::mem::take(&mut model.inspect) && child.is_none() {
            child = Some(inspector::Inspector::open(&mut window)?);
        }
        if let Some(i) = child.as_mut()
            && !i.step(inbox.port(), h)?
        {
            let i = child.take().unwrap();
            i.window.destroy()?;
            report(h, "inspector closed")?;
        }
        let event = match window.poll() {
            Ok(Some(e)) => e,
            Ok(None) => {
                if !armed {
                    window.arm(inbox.port(), 1)?;
                    armed = true;
                }
                let until = child
                    .as_ref()
                    .map_or(WAIT_FOREVER, |i| i.window.wake_at())
                    .min(window.wake_at());
                let wake = match inbox.wait(until) {
                    Err(sumi_rt::Error::TimedOut) => continue,
                    r => r.map_err(from_error)?,
                };
                match wake {
                    Wake::Ready(1) => {
                        armed = false;
                        continue;
                    }
                    Wake::Ready(2) => {
                        resume(h)?;
                        hold = false;
                        WindowEvent::Redraw
                    }
                    Wake::Ready(key) if key > 2 => {
                        if let Some(i) = child.as_mut()
                            && i.window.identity().1 == key
                        {
                            i.armed = false;
                        }
                        continue;
                    }
                    Wake::Ready(_) => return Err(BAD_MESSAGE),
                    Wake::Message((launch, msg)) => {
                        let startup = matches!(msg, Completion::Started(_));
                        app.post(launch, Message::Worker(msg))
                            .map_err(|_| BAD_MESSAGE)?;
                        drain(&mut app, &mut model, delegate);
                        if !startup {
                            if let Some(count) = model.hidden_completion.take() {
                                let entry = if delegate { "delegate" } else { "loop" };
                                report(h, &format!("hidden worker complete {entry} {count}"))?;
                            }
                            continue;
                        }
                        report(h, "worker complete")?;
                        WindowEvent::Redraw
                    }
                }
            }
            Err(e) => {
                app.lost();
                drain(&mut app, &mut model, delegate);
                if let Some(token) = model.deferred {
                    if e != from_error(sumi_rt::Error::PeerClosed)
                        || !model.lost
                        || model.failed
                        || model.closing
                        || model.terminated
                        || model.draft != "n"
                        || !app.ended()
                        || app.main_window().is_some()
                        || app.decide(token, Vote::Allow)
                        || app
                            .post(target, Message::Window(WindowEvent::Redraw))
                            .is_ok()
                    {
                        return Err(BAD_MESSAGE);
                    }
                    report(
                        h,
                        "desktop lost draft retained stale vote and target refused",
                    )?;
                    // Stay alive until the controller kills the job.
                    resume(h)?;
                    return Err(BAD_MESSAGE);
                }
                return Err(e);
            }
        };
        if slow
            && delayed
            && matches!(&event,WindowEvent::Focus(f) if f.focused&&f.reset&&f.epoch>1)
        {
            report(h, "pressure epoch observed")?;
        }
        let close = matches!(event, WindowEvent::Close);
        match event {
            WindowEvent::Close => app.close(),
            WindowEvent::Configure(c) => {
                let old = model.full;
                app.configured(&c);
                drain(&mut app, &mut model, delegate);
                if old != model.full {
                    report(
                        h,
                        if model.full {
                            "fullscreen entered"
                        } else {
                            "fullscreen left"
                        },
                    )?
                }
            }
            WindowEvent::Redraw => app.redraw(),
            WindowEvent::Focus(f) => {
                model.epoch = f.focused.then_some(f.epoch);
                model.try_gesture = false;
                model.preedit.clear();
                if !window.tracks_activity() {
                    app.focus(f.focused);
                }
            }
            WindowEvent::Gesture(g) if model.try_gesture && model.epoch == Some(g.epoch) => {
                model.try_gesture = false;
                window.activate(g.clone(), id)?;
                if window.activate(g, id).err() != Some(sumi_proto::UNAVAILABLE) {
                    return Err(BAD_MESSAGE);
                }
                window.set_text_input(true)?;
                model.editing = true;
                report(h, "gesture consumed once, text enabled")?;
            }
            WindowEvent::Pointer(p) => report(
                h,
                match p.mode {
                    sumi_proto::window::RELATIVE => "relative motion enabled",
                    sumi_proto::window::FREE_POINTER => "pointer freed",
                    _ => "confined",
                },
            )?,
            WindowEvent::Activity(a) => {
                if !app.activity(&a) {
                    return Err(BAD_MESSAGE);
                }
                model.exposed = Some(a.main_visibility == sumi_app::VISIBLE);
                if a.key != 0 && app.responder().is_none() {
                    app.set_responder(a.key, Some(if a.key == a.main { 1 } else { 2 }));
                }
                drain(&mut app, &mut model, delegate);
                if app.main_window() != Some(id) || model.active != app.active() {
                    return Err(BAD_MESSAGE);
                }
                if probe && a.child == 0 && a.main_visibility == sumi_app::OFF_DESK {
                    finish
                        .try_send(Completion::Hidden(model.activations))
                        .map_err(|_| BAD_MESSAGE)?;
                }
                if a.child != 0 || a.serial > 1 {
                    report(
                        h,
                        &format!(
                            "activity key={} main={} responder={} starts={} visible={}",
                            a.key,
                            a.main,
                            app.responder().unwrap_or(0),
                            model.activations,
                            a.main_visibility
                        ),
                    )?;
                }
            }
            other => {
                match &other {
                    WindowEvent::Released(r) if model.sample.is_none() => {
                        report(h, &format!("released {} lease=0", r.commit))?
                    }
                    WindowEvent::FrameDone(done) => {
                        if let Some(sample) = &mut model.sample {
                            if sample.complete(h, model.size)? {
                                model.sample = None;
                            } else if sample.times.len() < 32 {
                                model.alternate = !model.alternate;
                                model.dirty = true;
                            }
                        } else {
                            report(h, &format!("presented {}", done.commit))?;
                        }
                        app.opened();
                    }
                    _ => {}
                }
                app.post(target, Message::Window(other))
                    .map_err(|_| BAD_MESSAGE)?;
            }
        }
        drain(&mut app, &mut model, delegate);
        if close && model.deferred.is_some() && !model.closing && !model.failed {
            report(h, "draft close deferred")?;
        }
        if std::mem::take(&mut model.composed) {
            if model.failed {
                return Err(BAD_MESSAGE);
            }
            model.editing = false;
            window.set_text_input(false)?;
            report(h, "composed U+00E9 once")?;
        }
        if std::mem::take(&mut model.relative) {
            window.set_pointer_mode(sumi_proto::window::RELATIVE)?;
        }
        if std::mem::take(&mut model.toggle_fullscreen) {
            window.request_fullscreen(!model.full)?;
            report(h, "app requested fullscreen transition")?;
        }
        if std::mem::take(&mut model.change_shape) {
            let bare = !model.custom;
            let regions = if bare {
                vec![sumi_proto::screen::Rect {
                    x: 0,
                    y: 0,
                    w: model.size.0 / 2,
                    h: model.size.1,
                }]
            } else {
                Vec::new()
            };
            window.set_shape(&sumi_proto::window::SetShape {
                bare,
                whole: !bare,
                regions,
            })?;
            model.custom = bare;
            report(
                h,
                if bare {
                    "frameless left half"
                } else {
                    "frame restored"
                },
            )?;
        }
        if model.failed {
            return Err(BAD_MESSAGE);
        }
        if model.closing {
            window.unregister_idle()?;
            window.destroy()?;
            app.destroyed();
            drain(&mut app, &mut model, delegate);
            // Release the last result only after its original window is gone.
            if probe {
                finish.try_send(Completion::Late).map_err(|_| BAD_MESSAGE)?;
                let until = deadline_after(3_000_000_000);
                loop {
                    match inbox.wait(until).map_err(from_error)? {
                        Wake::Ready(_) | Wake::Message((_, Completion::Hidden(_))) => continue,
                        Wake::Message((launch, Completion::Late)) if launch == target => {
                            if app.post(launch, Message::Worker(Completion::Late)).is_ok() {
                                return Err(BAD_MESSAGE);
                            }
                            report(h, "late worker rejected")?;
                            break;
                        }
                        _ => return Err(BAD_MESSAGE),
                    }
                }
            }
            drop(finish);
            worker
                .join()
                .map_err(|_| BAD_MESSAGE)?
                .map_err(from_error)?;
            if !app.ended() || !model.terminated {
                return Err(BAD_MESSAGE);
            }
            report(h, "close allowed last-window quit")?;
            return Ok(());
        }
        if model.dirty
            && model.exposed.unwrap_or(model.epoch.is_some())
            && !hold
            && model.worker
            && model.leases == 0
            && window.prepare(model.serial)?
            && let Some(mut frame) = window.frame()
        {
            if mode == 8 {
                // Premultiplied teal or warm ink. The two vertical bands
                // deliberately test zero, partial and full coverage.
                let w = model.size.0 as usize;
                for (i, p) in frame.pixels().iter_mut().enumerate() {
                    let x = i % w;
                    *p = if x < 24 {
                        0
                    } else if x >= w - 24 {
                        0xff243b42
                    } else if model.alternate {
                        0x80642018
                    } else {
                        0x80103040
                    };
                }
            } else {
                super::paint(frame.pixels(), model.size, model.alternate);
            }
            if slow && model.serial > 1 && !delayed {
                delayed = true;
                report(h, "hold resize")?;
                resume(h)?;
            }
            if let Some(sample) = &mut model.sample {
                sample.start = sumi_rt::clock_get();
            }
            match frame.commit() {
                Ok(commit) => {
                    model.dirty = false;
                    model.leases = 1;
                    if model.sample.is_none() {
                        report(
                            h,
                            &format!("commit {commit} {}x{} lease=1", model.size.0, model.size.1),
                        )?;
                    }
                }
                Err(sumi_proto::UNAVAILABLE) if window.connected() => {
                    report(h, "obsolete frame refused")?;
                }
                Err(e) if window.not_yet(e) => (),
                Err(e) => return Err(e),
            }
        }
    }
}
