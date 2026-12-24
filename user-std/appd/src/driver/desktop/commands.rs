//! The channel of the verified terminal's Fude process, on which it can only
//! offer the programs it starts, and the requests of those programs (`tools.rs`).
//! The private login controller, shell role attachment and arbitrary
//! paths are deliberately unreachable from these channels.
use super::*;
use actions::Actions;
use open::Work;
use sumi_exchange::open::Answer as Opened;
use sumi_proto::app::{action::Body, control, permissions};
/// The shells' keys end where those of the programs they connect begin.
pub(super) const SHELLS: u64 = 2 << 60;
/// The channel of one program. It has one request at a time, and nothing more is
/// read from it until that is answered.
pub(super) struct Line {
    channel: OwnedHandle,
    last: u64,
    work: Option<Work>,
}
/// What answering takes, apart from the line itself.
pub(super) struct Answering<'a> {
    pub(super) broker: &'a mut Broker,
    pub(super) actions: &'a mut Actions,
    pub(super) port: Handle,
    /// `appd`'s private folder and the user, for the chosen apps.
    pub(super) dir: &'a std::path::Path,
    pub(super) uid: u32,
    /// From `Driver::may_open`.
    pub(super) may_open: bool,
}
pub(super) struct Shell {
    channel: OwnedHandle,
    terminal: Owner,
    sender: Option<Stamp>,
}
impl Shell {
    pub(super) fn new(
        channel: OwnedHandle,
        terminal: Owner,
        port: Handle,
        i: Instance,
    ) -> Result<Self, Error> {
        if i.serial >= appd::tool::KEYS.start - SHELLS {
            return Err(Error::Invalid);
        }
        let s = Self {
            channel,
            terminal,
            sender: None,
        };
        s.arm(port, SHELLS | i.serial)?;
        Ok(s)
    }
    fn arm(&self, port: Handle, key: u64) -> Result<(), Error> {
        wait_async(
            raw(&self.channel),
            SIG_READABLE | SIG_PEER_CLOSED,
            port,
            key,
        )
    }
    pub(super) fn queued(&self) -> bool {
        wait_one(raw(&self.channel), SIG_READABLE | SIG_PEER_CLOSED, 0).is_ok()
    }
    /// The shell has ended, even if its channel is not being read now.
    pub(super) fn closed(&self) -> bool {
        wait_one(raw(&self.channel), SIG_PEER_CLOSED, 0).is_ok()
    }
    /// An error closes the channel.
    fn request(&mut self, d: &mut Driver, i: Instance) -> Result<(), Error> {
        let mut b = vec![0; action::MAX];
        let mut info = MsgInfo::default();
        let mut handles = [Handle(0); 2];
        channel_read(raw(&self.channel), &mut b, &mut handles, &mut info)?;
        let [first, second] = [0, 1].map(|n| (n < info.handles).then(|| own(handles[n as usize])));
        let sender = info.stamp;
        if sender.pid == 0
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
        let packet = &b[..info.bytes as usize];
        let offered =
            appd::tool::offered(packet, info.handles as usize).ok_or(Error::AccessDenied)?;
        let (Some(channel), Some(process)) = (first, second) else {
            return Err(Error::Invalid);
        };
        d.connect_tool(i, Owner::from(&sender), offered, channel, process);
        Ok(())
    }
}
impl Line {
    pub(super) fn new(channel: OwnedHandle) -> Self {
        Self {
            channel,
            last: 0,
            work: None,
        }
    }
    pub(super) fn handle(&self) -> Handle {
        raw(&self.channel)
    }
    pub(super) fn arm(&self, port: Handle, key: u64) -> Result<(), Error> {
        wait_async(self.handle(), SIG_READABLE | SIG_PEER_CLOSED, port, key)
    }
    pub(super) fn queued(&self) -> bool {
        wait_one(self.handle(), SIG_READABLE | SIG_PEER_CLOSED, 0).is_ok()
    }
    pub(super) fn closed(&self) -> bool {
        wait_one(self.handle(), SIG_PEER_CLOSED, 0).is_ok()
    }
    pub(super) fn busy(&self) -> bool {
        self.work.is_some()
    }
    /// Whether its request is with a worker.
    pub(super) fn looking(&self) -> bool {
        matches!(self.work, Some(Work::Look(_)))
    }
    /// The broker's part of the request. If the line goes, its outcome still has
    /// to be collected, or it would count against the session for ever.
    pub(super) fn ticket(&self) -> Option<Ticket> {
        self.work.as_ref().and_then(Work::ticket)
    }
    /// The caller is gone: nothing may start for it any more, and what `tell`
    /// asked is taken back unless the app has it already. The result is the
    /// ticket to collect.
    pub(super) fn abandon(&self, broker: &mut Broker) -> Option<u64> {
        let t = self.ticket()?;
        broker.abandon(t);
        Some(t.id)
    }
    pub(super) fn deadline(&self, now: u64) -> u64 {
        self.work.as_ref().map_or(WAIT_FOREVER, |w| w.deadline(now))
    }
    fn tell(&self, a: &Opened) -> Result<(), Error> {
        open::tell(self.handle(), self.last, a)
    }
    /// Goes on with a request that is with a worker. `caller` is whether whoever
    /// asked is still there. False if the channel cannot be used any more.
    pub(super) fn advance(&mut self, d: &mut Driver, caller: bool, key: u64) -> bool {
        let Some(work) = self.work.take() else {
            return true;
        };
        let allowed = caller && !self.closed() && d.may_open();
        match d.advance(work, allowed) {
            Ok(work) => {
                self.work = Some(work);
                true
            }
            Err(a) => self.tell(&a).is_ok() && self.arm(raw(&d.port), key).is_ok(),
        }
    }
    /// Answers the request once its outcome is known, and then reads on. `caller`
    /// and the result as for `advance`.
    pub(super) fn settle(&mut self, a: &mut Answering<'_>, caller: bool, key: u64) -> bool {
        let Some(t) = self.ticket() else { return true };
        let Some(result) = a.broker.take(t.id) else {
            return true;
        };
        let told = if let Some(Work::App(_, Some(app))) = self.work.take() {
            let allowed = a.may_open && caller && !self.closed();
            self.tell(&app.answer(result, allowed, a.dir, a.uid))
        } else {
            let to = Some(self.handle());
            a.actions
                .finish(to, t.id, self.last, t.instance.serial, code(result))
        };
        told.is_ok() && self.arm(a.port, key).is_ok()
    }
    fn next(&mut self, serial: u64) -> Result<(), Error> {
        if serial <= self.last {
            return Err(Error::AccessDenied);
        }
        self.last = serial;
        Ok(())
    }
    /// The caller has checked who sent `packet`. The lock, a session that is
    /// ending and the policy are checked here, the same for every caller.
    pub(super) fn request(
        &mut self,
        d: &mut Driver,
        packet: &[u8],
        end: Option<OwnedHandle>,
    ) -> Result<(), Error> {
        let h = raw(&self.channel);
        if end.is_some() && !packet.starts_with(Request::PREFIX) {
            return Err(Error::AccessDenied);
        }
        let deny = !d.may_open();
        let reply = |serial, code| Driver::answer_to(h, serial, 0, code);
        if packet.starts_with(Request::PREFIX) {
            let q =
                Request::decode(packet, usize::from(end.is_some())).map_err(|_| Error::Invalid)?;
            self.next(q.serial())?;
            if deny {
                return self.tell(&Opened::Refused);
            }
            return match d.begin(&q, end) {
                Ok(work) => {
                    self.work = Some(work);
                    Ok(())
                }
                Err(a) => self.tell(&a),
            };
        }
        match sumi_proto::Header::decode(packet)
            .map_err(|_| Error::Invalid)?
            .ordinal
        {
            control::OPEN => {
                let handles = usize::from(end.is_some());
                let q = Open::decode(packet, handles).map_err(|_| Error::Invalid)?;
                self.next(q.serial)?;
                if deny {
                    return reply(q.serial, Code::Denied);
                }
                // It goes to the copy that runs, whatever has become of its bundle.
                let running = d.running(q.directory, q.target).map(|(i, _)| i);
                match running.and_then(|i| d.submit_running(i, q.intent, None)) {
                    Ok(ticket) => {
                        self.work = Some(Work::App(ticket, None));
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
                    return match d.start_action(m.serial, m.target, directory, call, None, false) {
                        Ok(ticket) => {
                            self.work = Some(Work::App(ticket, None));
                            Ok(())
                        }
                        Err(code) => reply(m.serial, code),
                    };
                }
                if let Body::Describe(index) = m.body {
                    return d.describe(h, m.serial, m.target, index);
                }
                let Body::List(last) = m.body else {
                    return reply(m.serial, Code::Denied);
                };
                d.list_running(h, m.serial, last)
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
        if shell.request(self, i).is_ok() && shell.arm(raw(&self.port), key).is_ok() {
            self.desktop.as_mut().unwrap().shells.insert(i, shell);
        }
    }
    pub(in crate::driver) fn settle_shells(&mut self) {
        let may_open = self.may_open();
        let Some(d) = &mut self.desktop else { return };
        let mut a = Answering {
            broker: &mut self.broker,
            actions: &mut self.actions,
            port: raw(&self.port),
            dir: &self.access.dir,
            uid: self.owner.uid,
            may_open,
        };
        d.shells.retain(|i, _| self.children.contains_key(i));
        d.settle_tools(&mut a);
    }
}
impl Desktop {
    /// Before the screen locks: whoever asked is told that it was refused, so an
    /// app must not go on starting for it. What the launcher started does go on.
    /// The lines collect their outcomes themselves.
    pub(super) fn abandon_lines(&self, broker: &mut Broker) {
        for program in self.tools.programs() {
            program.abandon(broker);
        }
    }
    /// When a request that is with a worker has to be looked at again.
    pub(in crate::driver) fn work_deadline(&self, now: u64) -> u64 {
        let all = self.tools.programs().map(|p| p.deadline(now));
        all.min().unwrap_or(WAIT_FOREVER)
    }
}
