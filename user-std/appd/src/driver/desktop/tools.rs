//! The connections of `open`, `tell` and `security`. The shell that starts one
//! offers its process on the command channel (`commands.rs`). `appd::tool`
//! decides who gets access and to what. A connection never outlives its process
//! or its shell.
use super::*;
use appd::tool::Connection;
use commands::{Answering, Line, Shell};
use sumi_proto::app::tool::BUSY;

pub(super) struct Program {
    line: Line,
    /// Wait-only. The connection ends with this process.
    process: OwnedHandle,
}
impl Program {
    fn arm(&self, port: Handle, key: u64) -> Result<(), Error> {
        self.line.arm(port, key + 1)
    }
    /// The notice that it ended may still be queued.
    fn running(&self) -> bool {
        matches!(
            wait_one(raw(&self.process), SIG_EXITED, 0),
            Err(Error::TimedOut)
        )
    }
    pub(super) fn deadline(&self, now: u64) -> u64 {
        self.line.deadline(now)
    }
    pub(super) fn abandon(&self, broker: &mut Broker) -> Option<u64> {
        self.line.abandon(broker)
    }
}
/// Whether the program and the shell that started it are still there.
fn caller(c: &Connection<Program>, shells: &BTreeMap<Instance, Shell>) -> bool {
    c.program.running() && shells.get(&c.terminal).is_some_and(|s| !s.closed())
}

impl Driver {
    /// Nothing that goes wrong here is the shell's fault, so it only closes the
    /// new connection. A locked or ending session accepts an offer too: then the
    /// program gets `Denied` as its answer and can say why.
    pub(super) fn connect_tool(
        &mut self,
        terminal: Instance,
        shell: Owner,
        offered: u64,
        channel: OwnedHandle,
        process: OwnedHandle,
    ) {
        let Some(desktop) = &mut self.desktop else {
            return;
        };
        if !desktop.tools.room(terminal) {
            let _ = channel_write(raw(&channel), BUSY, &[]);
            return;
        }
        let port = raw(&self.port);
        let program = Program {
            line: Line::new(channel, false),
            process,
        };
        let Some(key) = desktop.tools.add(terminal, shell, offered, program) else {
            return;
        };
        // The connection is only useful if both its end and its messages are seen.
        if let Some(c) = desktop.tools.take(key)
            && wait_async(raw(&c.program.process), SIG_EXITED, port, key).is_ok()
            && c.program.arm(port, key).is_ok()
        {
            desktop.tools.put(key, c);
        }
    }

    pub(super) fn tool_event(&mut self, key: u64) {
        let Some(mut c) = self.desktop.as_mut().and_then(|d| d.tools.take(key)) else {
            return;
        };
        let ended = key & 1 == 0;
        let key = key & !1;
        let live = !ended
            && self.tool_request(&mut c).is_ok()
            && (c.program.line.busy() || c.program.arm(raw(&self.port), key).is_ok());
        let Some(desktop) = &mut self.desktop else {
            return;
        };
        if live {
            desktop.tools.put(key, c);
        } else {
            let ticket = c.program.abandon(&mut self.broker);
            desktop.panel_tickets.extend(ticket);
        }
    }

    fn tool_request(&mut self, c: &mut Connection<Program>) -> Result<(), Error> {
        let mut b = vec![0; action::MAX];
        let (sender, n, end) = read(c.program.line.handle(), &mut b)?;
        let packet = &b[..n];
        if !self.desktop.as_ref().is_some_and(|d| caller(c, &d.shells)) {
            return Err(Error::PeerClosed);
        }
        let terminal = self.children.get(&c.terminal).ok_or(Error::PeerClosed)?;
        let image = terminal.image(sender.pid);
        if !c.permits(
            Owner::from(&sender),
            image,
            packet,
            usize::from(end.is_some()),
        ) {
            return Err(Error::AccessDenied);
        }
        c.program.line.request(self, packet, end)
    }

    pub(in crate::driver) fn advance_tools(&mut self) {
        let Some(d) = &mut self.desktop else { return };
        let mut waiting = Vec::new();
        d.tools.retain(|key, c| {
            waiting.extend(c.program.line.looking().then_some(key));
            true
        });
        for key in waiting {
            let c = self.desktop.as_mut().and_then(|d| d.tools.take(key));
            let Some(mut c) = c else { continue };
            let caller = self.desktop.as_ref().is_some_and(|d| caller(&c, &d.shells));
            if c.program.line.advance(self, caller, key + 1)
                && let Some(d) = &mut self.desktop
            {
                d.tools.put(key, c);
            }
        }
    }
}
impl Desktop {
    /// Runs before every wait, so no message of a program is read after its
    /// shell is gone.
    pub(super) fn settle_tools(&mut self, a: &mut Answering<'_>) {
        self.tools.retain(|key, c| {
            if self.shells.contains_key(&c.terminal) {
                let caller = c.program.line.busy() && caller(c, &self.shells);
                return c.program.line.settle(a, caller, key + 1);
            }
            self.panel_tickets.extend(c.program.abandon(a.broker));
            false
        });
    }
    /// As for the shells: nothing that was queued behind the lock may run.
    pub(super) fn unlock_tools(&mut self) {
        self.tools.retain(|_, c| {
            if c.survives_unlock(c.program.line.queued()) {
                return true;
            }
            let ticket = c.program.line.ticket();
            self.panel_tickets.extend(ticket.map(|t| t.id));
            false
        });
    }
}
