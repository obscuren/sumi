use super::*;
use sumi_exchange::program::{MAX, Message};
use sumi_proto::{
    Stamp,
    app::control::Answer,
    screen::mods,
    window::{BUTTON, COMMIT_TEXT, KEY, desktop::chooser::*},
};
use sumi_rt::{
    MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write, handle_close, wait_async,
};

#[derive(Debug, Clone, Copy)]
pub enum LaunchEvent {
    Ready,
    Shown,
    Filtered,
    Result(Answer),
}
struct Port(Handle);
impl Drop for Port {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}
enum Update {
    Choose(u64, u16, bool),
    Invalidated,
    Listed,
    Answer(Answer),
}
/// The longest that `appd` takes for a valid answer to `Open`, with room. The
/// person has 121 s for the permission sheet (`hold` in appd/src/driver/access.rs).
/// Before the sheet `appd` reads the bundle. After it `appd` checks the bundle
/// again, checks the icon and starts the program. Each of these four has `STARTUP`
/// (appd/src/lib.rs). Change these together: a launcher that gives up earlier ends
/// while the person still reads.
const ANSWER: u64 = (121 + 4 * 8 + 5) * SECOND;
struct Link {
    h: Handle,
    sender: Option<Stamp>,
    serial: u64,
    outstanding: Option<bool>,
    /// When the answer must be here, however often the loop turns until then.
    deadline: u64,
}
impl Link {
    fn arm(&self, port: Handle) -> Result<()> {
        wait_async(self.h, SIG_READABLE | SIG_PEER_CLOSED, port, 2).map_err(from_error)
    }
    fn request(&mut self, q: Message) -> Result<()> {
        if self.outstanding.is_some() {
            return Err(sumi_proto::BUSY);
        }
        self.serial = self.serial.checked_add(1).ok_or(BAD_MESSAGE)?;
        if self.serial != q.serial() {
            return Err(BAD_MESSAGE);
        }
        let bytes = q.encode().map_err(|_| BAD_MESSAGE)?;
        channel_write(self.h, &bytes, &[]).map_err(from_error)?;
        self.outstanding = Some(!matches!(q, Message::Scan(_)));
        self.deadline = deadline_after(ANSWER);
        Ok(())
    }
    fn receive(&mut self, model: &mut Launcher) -> Result<Update> {
        let mut b = vec![0; MAX];
        let mut info = MsgInfo::default();
        channel_read(self.h, &mut b, &mut [], &mut info).map_err(from_error)?;
        if info.stamp.pid == 0 || self.sender.is_some_and(|s| s != info.stamp) {
            return Err(BAD_MESSAGE);
        }
        self.sender = Some(info.stamp);
        let b = &b[..info.bytes as usize];
        // This independent notification never completes the pending Scan
        // or Open, even if it races that request's reply.
        if b == sumi_exchange::program::INVALIDATED {
            return Ok(Update::Invalidated);
        }
        if let Ok(sumi_exchange::program::Menu::Choose(rev, index, remove)) =
            sumi_exchange::program::Menu::decode(b)
        {
            return Ok(Update::Choose(rev, index, remove));
        }
        let opening = self.outstanding.take().ok_or(BAD_MESSAGE)?;
        if !opening && b.starts_with(b"SP02") {
            let Message::List(serial, rows) = Message::decode(b).map_err(|_| BAD_MESSAGE)? else {
                return Err(BAD_MESSAGE);
            };
            if serial != self.serial {
                return Err(BAD_MESSAGE);
            }
            model.refresh(rows);
            return Ok(Update::Listed);
        }
        let a = Answer::decode(b)?;
        if a.serial != self.serial {
            return Err(BAD_MESSAGE);
        }
        if !opening {
            model.refresh(vec![]);
        }
        Ok(Update::Answer(a))
    }
}
pub fn launcher(startup: Handle, mut report: impl FnMut(LaunchEvent) -> Result<()>) -> Result<()> {
    let mut w = Window::join_component(startup, "Programs", Launcher::WIDTH, Launcher::HEIGHT)?;
    let (generation, window) = w.identity();
    let mut app = sumi_app::Dispatcher::<()>::new(sumi_app::Launch {
        generation,
        window,
        reason: sumi_proto::app::Intent::Direct,
        instance: None,
    });
    while let Some(e) = app.poll() {
        app.default_action(&e);
    }
    let port = Port(port_create().map_err(from_error)?);
    let mut link = Link {
        h: startup,
        sender: None,
        serial: 0,
        outstanding: None,
        deadline: 0,
    };
    let mut model = Launcher::default();
    model.terminal = std::env::var("SUMI_TERMINAL").as_deref() == Ok("1");
    let mut text = Text::default();
    let style = session_appearance(generation);
    let mut config = None;
    let mut armed = false;
    let mut bound = false;
    let mut answered = false;
    let mut extent = None;
    let mut showing = false;
    let mut dirty = false;
    let mut focus = None;
    let mut pending = None;
    let mut ready = false;
    let mut scan = false;
    let relay = std::env::var("SUMI_PIN_RELAY").as_deref() == Ok("1");
    let mut revision = 0u64;
    let mut snapshot = Vec::new();
    let mut told = None;
    link.arm(port.0)?;
    link.request(Message::Scan(link.serial.saturating_add(1)))?;
    loop {
        while let Some(e) = w.poll()? {
            match e {
                Event::Configure(c) => {
                    if c.width != Launcher::WIDTH || c.height != Launcher::HEIGHT || c.scale != 1 {
                        return Err(BAD_MESSAGE);
                    }
                    app.configured(&c);
                    config = Some(c.serial);
                    dirty = true;
                }
                Event::Focus(f) => {
                    focus = f.focused.then_some(f.epoch);
                    if !f.focused {
                        showing = false;
                        ready = false;
                        model.reset();
                    }
                }
                Event::Activity(a) => {
                    app.activity(&a);
                }
                Event::Shortcut(q) => match q.action {
                    BEGIN => {
                        showing = true;
                        ready = false;
                        dirty = true;
                        scan = true;
                        model.open();
                    }
                    ACCEPT | ACCEPT_TERMINAL => {
                        if showing
                            && ready
                            && !scan
                            && link.outstanding.is_none()
                            && let Some(req) = (if q.action == ACCEPT_TERMINAL {
                                model.terminal_selection(link.serial.saturating_add(1))
                            } else {
                                model.selection(link.serial.saturating_add(1))
                            })
                        {
                            link.request(req)?;
                        }
                        showing = false;
                        ready = false;
                    }
                    CANCEL => {
                        showing = false;
                        ready = false;
                        model.reset();
                    }
                    // A terminal needs a trusted system binding. Never
                    // resolve this shortcut by an untrusted display name.
                    TERMINAL => {
                        if model.terminal && link.outstanding.is_none() {
                            link.request(Message::Terminal(link.serial.saturating_add(1), None))?;
                        }
                    }
                    _ => return Err(BAD_MESSAGE),
                },
                Event::Input(input) if showing && focus == Some(input.epoch) => {
                    for k in input.events {
                        if k.kind == BUTTON
                            && k.value == 1
                            && matches!(k.code, 1 | 2)
                            && ready
                            && !scan
                            && !dirty
                            && pending.is_none()
                            && link.outstanding.is_none()
                            && let Some((x, y)) = k.position
                        {
                            model.point(x, y, k.code == 2);
                            dirty = true;
                            continue;
                        }
                        if k.kind != KEY || !matches!(k.value, 1 | 2) {
                            continue;
                        }
                        match k.code {
                            0x2b if k.value == 1 && k.mods == 0 => model.toggle_mode(),
                            0x65 if k.value == 1 => model.toggle_details(),
                            0x43 if k.value == 1 && k.mods == mods::SHIFT => model.toggle_details(),
                            0x3b if k.value == 1
                                && k.mods == 0
                                && ready
                                && !scan
                                && !dirty
                                && pending.is_none()
                                && link.outstanding.is_none() =>
                            {
                                model.toggle_pin()
                            }
                            0x51 => model.step(1),
                            0x52 => model.step(-1),
                            0x2a => model.backspace(),
                            0x3e => scan = true,
                            _ => continue,
                        }
                        dirty = true;
                    }
                }
                Event::Text(t) if showing && focus == Some(t.epoch) => {
                    for edit in t.edits {
                        if edit.kind == COMMIT_TEXT {
                            model.insert(&edit.text);
                            dirty = true;
                        }
                    }
                }
                Event::FrameDone(d) => {
                    let (id, filtered) = pending.take().ok_or(BAD_MESSAGE)?;
                    if d.commit != id {
                        return Err(BAD_MESSAGE);
                    }
                    app.opened();
                    if !showing || focus.is_none() {
                        continue;
                    }
                    // Text counts from the first frame, also before the list
                    // is there. Without a frame it has no focus to get any.
                    if !ready {
                        // The picture after a refusal brings another try.
                        let r = w.set_text_input(true);
                        if !w.tried(r)? {
                            continue;
                        }
                    }
                    if !dirty && !scan && link.outstanding.is_none() {
                        ready = true;
                        report(if filtered {
                            LaunchEvent::Filtered
                        } else {
                            LaunchEvent::Shown
                        })?;
                    }
                }
                Event::Discarded(_) => {
                    pending = None;
                    dirty = true;
                }
                Event::Redraw => dirty = true,
                Event::Close => app.close(),
                _ => (),
            }
        }
        while let Some(e) = app.poll() {
            if matches!(e, sumi_app::Event::WillClose) {
                w.destroy()?;
                app.destroyed();
                while let Some(e) = app.poll() {
                    app.default_action(&e);
                }
                return Ok(());
            }
            app.default_action(&e);
        }
        if relay
            && let Some(pins) = model.pin_update(scan || link.outstanding == Some(false), &snapshot)
        {
            revision = revision.checked_add(1).ok_or(BAD_MESSAGE)?;
            let packet = sumi_exchange::program::Menu::Pins(
                revision,
                pins.iter().map(|(_, title)| title.clone()).collect(),
            )
            .encode()
            .map_err(|_| BAD_MESSAGE)?;
            channel_write(startup, &packet, &[]).map_err(from_error)?;
            snapshot = pins;
        }
        if (showing || relay) && scan && link.outstanding.is_none() {
            link.request(Message::Scan(link.serial.saturating_add(1)))?;
            scan = false;
        }
        if !showing {
            w.unregister_idle()?;
            extent = None;
        } else if dirty
            && pending.is_none()
            && config.is_some()
            && extent != Some(model.height())
            && (model.reading || !scan && link.outstanding.is_none())
        {
            let r = w.role(OVERLAY, FIT_HEIGHT, model.height());
            if w.tried(r)? {
                extent = Some(model.height());
            }
        }
        if showing
            && dirty
            && (model.reading || !scan && link.outstanding.is_none())
            && pending.is_none()
            && extent == Some(model.height())
            && let Some(serial) = config
            && w.prepare_single(serial)?
            && let Some(mut f) = w.frame()
        {
            model
                .paint(f.pixels(), &mut text, &style.theme)
                .map_err(|_| BAD_MESSAGE)?;
            pending = f
                .offer()?
                .map(|id| (id, !model.query.is_empty() && model.visible().count() == 1));
            dirty = false;
            continue;
        }
        if answered && !bound {
            let r = w.hotkey(SPACE, mods::SUPER, BEGIN);
            bound = w.tried(r)?;
            if bound {
                report(LaunchEvent::Ready)?;
            }
        }
        if relay && bound && told != Some(showing) {
            let packet = sumi_exchange::program::Menu::Shown(showing).encode();
            // If there is no room for it, the next turn says it.
            if channel_write(startup, &packet.map_err(|_| BAD_MESSAGE)?, &[]).is_ok() {
                told = Some(showing);
            }
        }
        if !armed {
            w.arm(port.0, 1)?;
            armed = true;
        }
        let deadline = if link.outstanding.is_some() {
            link.deadline
        } else {
            sumi_rt::WAIT_FOREVER
        };
        let Some(packet) = w.wait_port(port.0, deadline).map_err(from_error)? else {
            if clock_get() >= deadline {
                return Err(from_error(Error::TimedOut));
            }
            continue;
        };
        match packet.key {
            1 => armed = false,
            2 => {
                let update = link.receive(&mut model)?;
                link.arm(port.0)?;
                dirty = true;
                match update {
                    Update::Choose(rev, index, remove) => {
                        if relay
                            && !showing
                            && !scan
                            && link.outstanding.is_none()
                            && rev == revision
                            && let Some((id, _)) = snapshot.get(index as usize)
                            && model.pinned(*id)
                        {
                            if remove {
                                model.unpin(*id)
                            } else {
                                link.request(Message::Open(link.serial.saturating_add(1), *id))?;
                            }
                        }
                        continue;
                    }
                    Update::Invalidated => {
                        ready = false;
                        scan = true;
                        continue;
                    }
                    Update::Answer(a) => report(LaunchEvent::Result(a))?,
                    Update::Listed => (),
                }
                // One that was asked for before the opening does not count.
                if !scan && link.outstanding.is_none() {
                    model.listed();
                }
                answered = true;
            }
            _ => return Err(BAD_MESSAGE),
        }
    }
}
