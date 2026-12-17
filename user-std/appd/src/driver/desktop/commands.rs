//! A separate endpoint for the verified terminal's Fude process. The
//! private login controller, shell role attachment and arbitrary
//! paths are deliberately unreachable from this command channel.
use super::*;
use sumi_exchange::association::{Operation as Handler, Request as Association};
use sumi_exchange::program::Message as ProgramRequest;
use sumi_proto::app::{action::Body, control, permissions};
pub(super) const SHELLS: u64 = 2 << 60;
pub(super) struct Shell {
    channel: OwnedHandle,
    terminal: Owner,
    sender: Option<Stamp>,
    last: u64,
    book: appd::programs::Book,
    pub(super) pending: Option<Ticket>,
}
impl Shell {
    pub(super) fn new(
        channel: OwnedHandle,
        terminal: Owner,
        port: Handle,
        i: Instance,
    ) -> Result<Self, Error> {
        let s = Self {
            channel,
            terminal,
            sender: None,
            last: 0,
            book: Default::default(),
            pending: None,
        };
        s.arm(port, i)?;
        Ok(s)
    }
    fn arm(&self, port: Handle, i: Instance) -> Result<(), Error> {
        wait_async(
            raw(&self.channel),
            SIG_READABLE | SIG_PEER_CLOSED,
            port,
            SHELLS | i.serial,
        )
    }
    pub(super) fn queued(&self) -> bool {
        wait_one(raw(&self.channel), SIG_READABLE | SIG_PEER_CLOSED, 0).is_ok()
    }
    fn next(&mut self, serial: u64) -> Result<(), Error> {
        if serial <= self.last {
            return Err(Error::AccessDenied);
        }
        self.last = serial;
        Ok(())
    }
    fn associate(
        &self,
        d: &mut Driver,
        q: Association<'_>,
        end: Option<OwnedHandle>,
    ) -> Result<Option<Ticket>, Code> {
        use appd::associations;
        let uid = d.owner.uid;
        let id = match q.operation {
            Handler::Clear => None,
            Handler::Set(key) => {
                let choice = self.book.select(key).ok_or(Code::Stale)?;
                let until = deadline_after(STARTUP);
                let list = d.catalogue(until)?;
                let record = d.registry.get(&choice.location).ok_or(Code::Stale)?;
                let entry = list.get(&choice.location).map_err(|_| Code::Stale)?;
                if Some(record.installation) != choice.installation
                    || !choice.matches(entry, d.pin_application(entry, until)?.digest())
                {
                    return Err(Code::Stale);
                }
                if !entry.manifest.files.accepts.iter().any(|t| t == q.mime) {
                    return Err(Code::Unsupported);
                }
                Some(record.installation)
            }
            Handler::Open => {
                let id = associations::get(&d.access.dir, uid, q.mime)
                    .map_err(|_| Code::Failed)?
                    .ok_or(Code::Stale)?;
                let (at, record) = d
                    .registry
                    .entries()
                    .find(|(_, r)| r.installation == id)
                    .map(|(a, r)| (a.clone(), r.clone()))
                    .ok_or(Code::Stale)?;
                let open = Open {
                    serial: q.serial,
                    target: 0,
                    directory: &at.directory,
                    intent: Intent::Documents,
                };
                return d
                    .submit(open, end, Source::Default(&at, &record, q.mime))
                    .map(Some);
            }
        };
        associations::update(&d.access.dir, uid, q.mime, id).map_err(|_| Code::Failed)?;
        Ok(None)
    }
    fn request(&mut self, d: &mut Driver, i: Instance) -> Result<(), Error> {
        let h = raw(&self.channel);
        let mut b = vec![0; action::MAX];
        let (sender, n, end) = read(h, &mut b)?;
        if self.sender.is_some_and(|s| sender != s)
            || sender.uid != self.terminal.uid
            || sender.app != self.terminal.app
            || sender.pid == self.terminal.pid
            || d.children
                .get(&i)
                .is_none_or(|child| child.owner != self.terminal)
        {
            return Err(Error::AccessDenied);
        }
        self.sender = Some(sender);
        let packet = &b[..n];
        if end.is_some()
            && !packet.starts_with(Association::PREFIX)
            && sumi_proto::Header::decode(packet).map(|h| h.ordinal) != Ok(control::OPEN)
        {
            return Err(Error::AccessDenied);
        }
        let deny = d.desktop.as_ref().is_none_or(|desk| desk.locked)
            || d.broker.preparing().is_some()
            || d.broker.committed();
        let reply = |serial, code| Driver::answer_to(h, serial, 0, code);
        if packet.starts_with(Association::PREFIX) {
            let q = Association::decode(packet, usize::from(end.is_some()))
                .map_err(|_| Error::Invalid)?;
            self.next(q.serial)?;
            if deny || d.access.policy.list().is_none() {
                return reply(q.serial, Code::Denied);
            }
            return match self.associate(d, q, end) {
                Ok(Some(ticket)) => {
                    self.pending = Some(ticket);
                    Ok(())
                }
                Ok(None) => reply(q.serial, Code::Reset),
                Err(code) => reply(q.serial, code),
            };
        }
        if packet.starts_with(b"SP02") {
            let request = ProgramRequest::decode(packet).map_err(|_| Error::Invalid)?;
            let serial = request.serial();
            self.next(serial)?;
            if deny {
                return reply(serial, Code::Denied);
            }
            return match request {
                ProgramRequest::Scan(_) => d.list_programs(h, &mut self.book, serial, None),
                ProgramRequest::Open(_, id) => {
                    let Some(choice) = self.book.select(id) else {
                        return reply(serial, Code::Stale);
                    };
                    let open = Open {
                        serial,
                        target: 0,
                        directory: &choice.location.directory,
                        intent: Intent::Launch,
                    };
                    match d.submit(open, None, Source::Launcher(choice)) {
                        Ok(ticket) => {
                            self.pending = Some(ticket);
                            Ok(())
                        }
                        Err(code) => reply(serial, code),
                    }
                }
                _ => reply(serial, Code::Denied),
            };
        }
        match sumi_proto::Header::decode(packet)
            .map_err(|_| Error::Invalid)?
            .ordinal
        {
            control::OPEN => {
                let q =
                    Open::decode(packet, usize::from(end.is_some())).map_err(|_| Error::Invalid)?;
                self.next(q.serial)?;
                if deny {
                    return reply(q.serial, Code::Denied);
                }
                match d.submit(q, end, Source::Fude) {
                    Ok(ticket) => {
                        self.pending = Some(ticket);
                        Ok(())
                    }
                    Err(code) => reply(q.serial, code),
                }
            }
            permissions::INSPECT => {
                let q = permissions::Query::decode(packet).map_err(|_| Error::Invalid)?;
                self.next(q.serial)?;
                if deny {
                    return reply(q.serial, Code::Denied);
                }
                d.permissions(h, q)
            }
            action::ACTION => {
                let m = Message::decode(packet, 0).map_err(|_| Error::Invalid)?;
                self.next(m.serial)?;
                if deny {
                    return reply(m.serial, Code::Denied);
                }
                if let Body::Send { directory, call } = m.body {
                    return match d.start_action(m.serial, m.target, directory, call, None) {
                        Ok(ticket) => {
                            self.pending = Some(ticket);
                            Ok(())
                        }
                        Err(code) => reply(m.serial, code),
                    };
                }
                if let Body::Describe(index) = m.body {
                    return d.describe(h, m.serial, m.target, index);
                }
                let Body::List(index) = m.body else {
                    return reply(m.serial, Code::Denied);
                };
                let desk = d.desktop.as_ref().ok_or(Error::Invalid)?;
                let Some((id, p, ready)) = d
                    .broker
                    .running()
                    .filter(|(id, _, _)| d.children.contains_key(id))
                    .nth(index as usize)
                else {
                    return reply(m.serial, Code::Stale);
                };
                let entry = if p.installation == desk.record.installation {
                    &desk.entry
                } else {
                    d.access.entries.get(&id).ok_or(Error::Invalid)?
                };
                actions::send(
                    h,
                    Message {
                        serial: m.serial,
                        target: id,
                        body: Body::Running {
                            directory: entry.location.directory.clone(),
                            background: p.background,
                            ready,
                        },
                    },
                    None,
                )
            }
            _ => Err(Error::Invalid),
        }
    }
}
impl Driver {
    pub(in crate::driver) fn invalidate_shell_books(&mut self) {
        if let Some(desktop) = &mut self.desktop {
            for shell in desktop.shells.values_mut() {
                shell.book.invalidate();
            }
        }
    }
    pub(super) fn shell_command(&mut self, key: u64) {
        let i = Instance {
            session: self.generation,
            serial: key - SHELLS,
        };
        let Some(mut shell) = self
            .desktop
            .as_mut()
            .and_then(|desk| desk.shells.remove(&i))
        else {
            return;
        };
        if shell.request(self, i).is_ok()
            && (shell.pending.is_some() || shell.arm(raw(&self.port), i).is_ok())
        {
            self.desktop.as_mut().unwrap().shells.insert(i, shell);
        }
    }
    pub(in crate::driver) fn settle_shells(&mut self) {
        let Some(d) = &mut self.desktop else { return };
        d.shells.retain(|i, shell| {
            if !self.children.contains_key(i) {
                if let Some(t) = shell.pending {
                    d.panel_tickets.push(t.id);
                }
                return false;
            }
            let Some(t) = shell.pending else { return true };
            let Some(result) = self.broker.take(t.id) else {
                return true;
            };
            shell.pending = None;
            self.actions
                .finish(
                    Some(raw(&shell.channel)),
                    t.id,
                    shell.last,
                    t.instance.serial,
                    code(result),
                )
                .is_ok()
                && shell.arm(raw(&self.port), *i).is_ok()
        });
    }
}
