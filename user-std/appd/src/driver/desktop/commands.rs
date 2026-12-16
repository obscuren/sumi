//! A separate endpoint for the verified terminal's Fude process. The
//! private login controller, shell role attachment and path-based user
//! catalogue are deliberately unreachable from this command channel.
use super::*;
use sumi_proto::app::{action::Body, control, permissions};
pub(super) const SHELLS: u64 = 2 << 60;
pub(super) struct Shell {
    channel: OwnedHandle,
    terminal: Owner,
    sender: Option<Stamp>,
    last: u64,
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
    fn request(&mut self, d: &mut Driver, i: Instance) -> Result<(), Error> {
        let h = raw(&self.channel);
        let mut b = vec![0; action::MAX];
        let (sender, n, end) = read(h, &mut b)?;
        if end.is_some()
            || self.sender.is_some_and(|s| sender != s)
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
        let deny = d.desktop.as_ref().is_none_or(|desk| desk.locked)
            || d.broker.preparing().is_some()
            || d.broker.committed();
        let reply = |serial, code| Driver::answer_to(h, serial, 0, code);
        match sumi_proto::Header::decode(packet)
            .map_err(|_| Error::Invalid)?
            .ordinal
        {
            control::OPEN => {
                let q = Open::decode(packet, 0).map_err(|_| Error::Invalid)?;
                self.next(q.serial)?;
                let desk = d.desktop.as_ref().ok_or(Error::Invalid)?;
                if deny || q.directory != desk.entry.location.directory || q.target != 0 {
                    return reply(q.serial, Code::Denied);
                }
                // A terminal launch creates an independent session. No
                // template, command or shell data can be supplied here.
                if q.intent != Intent::Launch {
                    return reply(q.serial, Code::Unsupported);
                }
                match d.open_terminal(None) {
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
                if deny || !matches!(q.op, permissions::Operation::List(_)) {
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
                let Body::List(index) = m.body else {
                    return reply(
                        m.serial,
                        if matches!(m.body, Body::Describe(_)) {
                            Code::Stale
                        } else {
                            Code::Denied
                        },
                    );
                };
                let desk = d.desktop.as_ref().ok_or(Error::Invalid)?;
                let Some((id, p, ready)) = d
                    .broker
                    .running()
                    .filter(|(id, p, _)| {
                        p.installation == desk.record.installation && d.children.contains_key(id)
                    })
                    .nth(index as usize)
                else {
                    return reply(m.serial, Code::Stale);
                };
                actions::send(
                    h,
                    Message {
                        serial: m.serial,
                        target: id,
                        body: Body::Running {
                            directory: desk.entry.location.directory.clone(),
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
            Self::answer_to(
                raw(&shell.channel),
                shell.last,
                t.instance.serial,
                code(result),
            )
            .is_ok()
                && shell.arm(raw(&self.port), *i).is_ok()
        });
    }
}
