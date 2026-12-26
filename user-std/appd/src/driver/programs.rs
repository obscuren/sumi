//! A replaceable launcher connection. It has no access to the private
//! issuer protocol. Its death never terminates the user session.
use super::*;
use appd::{
    Owner,
    programs::Book,
    terminal::{Role, Route, Selection},
};
use sumi_exchange::program::{MAX, Menu};
pub(super) const KEY: u64 = 0;
pub(super) struct Launcher {
    h: OwnedHandle,
    route: Route,
    book: Book,
    invalidated: bool,
}
impl Launcher {
    pub(super) fn new(owner: Owner, role: Role, h: OwnedHandle) -> Result<Self, Error> {
        Ok(Self {
            route: Route::new(owner, role).map_err(|_| Error::Invalid)?,
            h,
            book: Book::default(),
            invalidated: false,
        })
    }
    pub(super) fn send_menu(&self, m: Menu) {
        if let Ok(b) = m.encode() {
            let _ = channel_write(raw(&self.h), &b, &[]);
        }
    }
    pub(super) fn arm(&self, port: Handle) -> Result<(), Error> {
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
}
impl Driver {
    pub(super) fn invalidate_programs(&mut self) {
        if let Some(d) = &mut self.desktop {
            d.clear_pins(false);
        }
        let Some(l) = &mut self.launcher else { return };
        l.book.invalidate();
        if !l.invalidated {
            l.invalidated = true;
            if channel_write(raw(&l.h), sumi_exchange::program::INVALIDATED, &[]).is_err() {
                self.launcher = None;
            }
        }
    }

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
        let launcher = Launcher::new(owner, Role::Launcher, h)?;
        if self.program_ticket.is_none() {
            launcher.arm(raw(&self.port))?;
        }
        self.launcher = Some(launcher);
        Ok(())
    }
    pub(super) fn launch_packet(&mut self) -> Result<(), Error> {
        let mut l = self.launcher.take().ok_or(Error::PeerClosed)?;
        let mut buf = vec![0; MAX];
        let (stamp, n, transfer) = match read(raw(&l.h), &mut buf) {
            // The signal was for the one before it. This one has its own.
            Err(Error::ShouldWait) => {
                self.launcher = Some(l);
                return Ok(());
            }
            r => r?,
        };
        if transfer.is_some() || self.program_ticket.is_some() {
            return Err(Error::AccessDenied);
        }
        if buf[..n].starts_with(b"SM01") {
            let menu = Menu::decode(&buf[..n]).map_err(|_| Error::Invalid)?;
            if !l.route.launcher_owner(Owner::from(&stamp)) {
                return Err(Error::AccessDenied);
            }
            match (menu, &mut self.desktop) {
                (Menu::Pins(rev, names), Some(d)) if !l.invalidated => {
                    d.publish_pins(rev, names)?
                }
                (Menu::Shown(open), Some(d)) if !l.route.sheet() => d.launcher_shown(open),
                // Kokoro says only once that it was opened.
                (Menu::Shown(true), Some(d)) if l.route.sheet() => d.kokoro_opened(),
                (Menu::Pins(..) | Menu::Shown(_), _) => {}
                _ => return Err(Error::AccessDenied),
            }
            l.arm(raw(&self.port))?;
            self.launcher = Some(l);
            return Ok(());
        }
        // A home-only issuer never advertises an installed system terminal.
        let sealed = self.desktop.iter().flat_map(|d| &d.sealed);
        let sealed: Vec<_> = sealed.map(|s| (s.entry(), s.record())).collect();
        let (serial, selection) = self
            .broker
            .receive_program(
                &mut l.route,
                &l.book,
                Owner::from(&stamp),
                &buf[..n],
                &sealed,
            )
            .map_err(|_| Error::AccessDenied)?;
        match selection {
            Ok(Selection::Scan) => {
                l.invalidated = false;
                self.list_programs(raw(&l.h), &mut l.book, serial, &stamp)?;
            }
            Ok(Selection::Ordinary(choice)) => {
                let ticket = {
                    let open = Open {
                        serial,
                        target: 0,
                        directory: &choice.location.directory,
                        intent: Intent::Launch,
                    };
                    self.submit(open, None, Source::Launcher(&choice))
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
            Ok(Selection::Sealed(at)) => match self.open_sealed(&at, &Default::default()) {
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
            let late = matches!(result, Outcome::Expired | Outcome::Uncertain);
            self.sheet_answers(instance, late);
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
