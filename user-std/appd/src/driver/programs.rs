//! A replaceable launcher connection. It has no access to the private
//! issuer protocol. Its death never terminates the user session.
use super::*;
use appd::{
    Owner,
    programs::Book,
    terminal::{Role, Route, Selection},
};
use sumi_exchange::program::{MAX, Message as Request};
pub(super) const KEY: u64 = 0;
pub(super) struct Launcher {
    h: OwnedHandle,
    route: Route,
    book: Book,
}
impl Launcher {
    fn arm(&self, port: Handle) -> Result<(), Error> {
        wait_async(raw(&self.h), SIG_READABLE | SIG_PEER_CLOSED, port, KEY)
    }
    fn result(&self, serial: u64, instance: u64, result: Code) -> Result<(), Error> {
        let mut b = [0; 64];
        let n = Answer {
            serial,
            instance,
            result,
        }
        .encode(&mut b)
        .map_err(|_| Error::Invalid)?;
        channel_write(raw(&self.h), &b[..n], &[])
    }
    fn list(
        &mut self,
        root: Handle,
        view: Handle,
        serial: u64,
        origin: Origin,
    ) -> Result<(), Error> {
        let mut catalogue = Catalogue::default();
        let until = deadline_after(STARTUP);
        if catalogue.scan(origin, root, until).is_err() {
            self.book.invalidate();
            return self.result(serial, 0, Code::Failed);
        }
        let entries = catalogue
            .list(origin)
            .map(|e| {
                let digest = if e
                    .manifest
                    .supported(&["geometry", "overlay", "desktop"])
                    .is_ok()
                {
                    if origin == Origin::System {
                        sumi_bundle::guest::pin_boot(root, e, 8 << 20, until)
                    } else {
                        pin(root, view, e, 8 << 20, until)
                    }
                    .ok()
                    .map(|s| s.digest())
                } else {
                    None
                };
                (e, digest)
            })
            .collect();
        if clock_get() >= until {
            self.book.invalidate();
            return self.result(serial, 0, Code::Expired);
        }
        let Ok(items) = self.book.refresh(entries) else {
            return self.result(serial, 0, Code::Failed);
        };
        let packet = Request::List(serial, items)
            .encode()
            .map_err(|_| Error::Invalid)?;
        channel_write(raw(&self.h), &packet, &[])
    }
}
impl Driver {
    pub(super) fn attach_launcher(
        &mut self,
        packet: &[u8],
        transfer: Option<OwnedHandle>,
    ) -> Result<(), Error> {
        if packet.len() != 28 {
            return Err(Error::Invalid);
        }
        let n = |from: usize| u64::from_le_bytes(packet[from..from + 8].try_into().unwrap());
        let serial = n(4);
        if serial <= self.serial {
            return Err(Error::Invalid);
        }
        self.serial = serial;
        let owner = Owner {
            uid: self.owner.uid,
            pid: n(12),
            app: n(20),
        };
        if owner.pid == 0 || owner.app == 0 || owner.pid == self.owner.pid {
            return self.answer(serial, 0, Code::Denied);
        }
        if self.launcher.is_some() || self.program_ticket.is_some() {
            return self.answer(serial, 0, Code::Busy);
        }
        self.install_launcher(owner, transfer.ok_or(Error::Invalid)?)?;
        self.answer(serial, 0, Code::Reset)
    }
    pub(super) fn install_launcher(&mut self, owner: Owner, h: OwnedHandle) -> Result<(), Error> {
        let launcher = Launcher {
            route: Route::new(owner, Role::Launcher).map_err(|_| Error::Invalid)?,
            h,
            book: Book::default(),
        };
        if self.program_ticket.is_none() {
            launcher.arm(raw(&self.port))?;
        }
        self.launcher = Some(launcher);
        Ok(())
    }
    pub(super) fn launch_packet(&mut self) -> Result<(), Error> {
        let mut l = self.launcher.take().ok_or(Error::PeerClosed)?;
        let mut buf = vec![0; MAX];
        let (stamp, n, transfer) = read(raw(&l.h), &mut buf)?;
        if transfer.is_some() || self.program_ticket.is_some() {
            return Err(Error::AccessDenied);
        }
        // A home-only issuer never advertises an installed system terminal.
        let (serial, selection) = self
            .broker
            .receive_program(
                &mut l.route,
                &l.book,
                Owner::from(&stamp),
                &buf[..n],
                self.desktop.as_ref().map(|d| (&d.entry, &d.record)),
            )
            .map_err(|_| Error::AccessDenied)?;
        match selection {
            Ok(Selection::Scan) => l.list(
                self.root,
                self.view,
                serial,
                if self.desktop.is_some() {
                    Origin::System
                } else {
                    Origin::Home
                },
            )?,
            Ok(Selection::Ordinary(choice)) => {
                let ticket = {
                    let open = Open {
                        serial,
                        target: 0,
                        directory: &choice.location.directory,
                        intent: Intent::Launch,
                    };
                    self.submit(open, None, None, Some(&choice))
                };
                match ticket {
                    Ok(t) => self.program_ticket = Some((t.id, serial, t.instance.serial)),
                    Err(why) => l.result(serial, 0, why)?,
                }
            }
            Ok(Selection::Session(_) | Selection::Shortcut) => l.result(serial, 0, Code::Denied)?,
            Ok(Selection::Terminal(draft)) => match self.open_terminal(draft.as_deref()) {
                Ok(t) => self.program_ticket = Some((t.id, serial, t.instance.serial)),
                Err(why) => l.result(serial, 0, why)?,
            },
            Err(why) => l.result(serial, 0, why)?,
        }
        if self.program_ticket.is_none() {
            l.arm(raw(&self.port))?;
        }
        self.launcher = Some(l);
        Ok(())
    }
    pub(super) fn program_reply(&mut self) {
        if let Some((id, serial, instance)) = self.program_ticket
            && let Some(result) = self.broker.take(id)
        {
            self.program_ticket = None;
            if let Some(l) = &self.launcher
                && (if serial == 0 {
                    Ok(())
                } else {
                    l.result(serial, instance, code(result))
                })
                .and_then(|_| l.arm(raw(&self.port)))
                .is_err()
            {
                self.launcher = None;
            }
        }
    }
}
