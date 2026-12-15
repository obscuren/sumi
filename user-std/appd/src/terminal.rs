//! A shell subtree is a special grant. Bind it to a system installation
//! selected by the login owner, never to a label or a catalogue search.
use crate::Owner;
use sumi_bundle::{
    catalogue::{Entry, Origin},
    installation::Record,
};
use sumi_exchange::{Error, Result, program::Message};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Panel,
    Launcher,
}
pub struct Route {
    owner: Owner,
    role: Role,
    last: u64,
}
impl Route {
    pub fn new(owner: Owner, role: Role) -> Result<Self> {
        if owner.pid == 0 || owner.app == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            owner,
            role,
            last: 0,
        })
    }
    /// Each component has its own channel and sequence. A panel cannot
    /// browse the catalogue or propose command text.
    pub fn receive(&mut self, owner: Owner, packet: &[u8]) -> Result<Message> {
        if owner != self.owner {
            return Err(Error::Invalid);
        }
        let request = Message::decode(packet)?;
        if request.serial() <= self.last
            || matches!(request, Message::List(..))
            || (self.role == Role::Panel && !matches!(request, Message::Terminal(_, None)))
        {
            return Err(Error::Invalid);
        }
        self.last = request.serial();
        Ok(request)
    }
}
pub fn verifies(entry: &Entry, expected: &Record) -> bool {
    let m = &entry.manifest;
    entry.location.origin == Origin::System
        && entry.location.directory == "Suzuri.app"
        && m.application.id == "org.sumi.suzuri"
        && m.application.executable == "bin/suzuri"
        && !m.lifecycle.single_instance
        && !m.lifecycle.background
        && expected.id == m.application.id
        && expected.manifest == entry.source
        && m.supported(&[]).is_ok()
}
#[cfg(target_os = "sumi")]
pub fn pin(
    root: sumi_rt::Handle,
    entry: &Entry,
    registry: &sumi_bundle::installation::Registry,
    expected: &Record,
    until: u64,
) -> sumi_bundle::Result<sumi_bundle::guest::Program> {
    if !verifies(entry, expected) {
        return Err(sumi_bundle::Error::Changed);
    }
    let code = sumi_bundle::guest::pin_static(root, entry, 4 << 20, until)?;
    registry.launch_static(&entry.location, expected, code)
}
#[cfg(target_os = "sumi")]
pub fn prepare_draft(
    line: &str,
) -> std::result::Result<std::os::sumi::handle::OwnedHandle, sumi_rt::Error> {
    use std::os::sumi::handle::FromRawHandle;
    if !sumi_exchange::program::valid_draft(line) {
        return Err(sumi_rt::Error::Invalid);
    }
    let (tx, rx) = sumi_rt::channel_create()?;
    // SAFETY: fresh endpoints enter sole ownership before any fallible operation.
    let (_sender, receiver) = unsafe {
        (
            std::os::sumi::handle::OwnedHandle::from_raw_handle(tx.0),
            std::os::sumi::handle::OwnedHandle::from_raw_handle(rx.0),
        )
    };
    sumi_rt::channel_write(tx, line.as_bytes(), &[])?;
    Ok(receiver)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn panel_is_launch_only_and_issuer_checks_replay_and_peer() {
        let owner = Owner {
            uid: 7,
            app: 2,
            pid: 3,
        };
        let mut panel = Route::new(owner, Role::Panel).unwrap();
        let mut launcher = Route::new(owner, Role::Launcher).unwrap();
        for m in [
            Message::Scan(1),
            Message::Open(2, 7),
            Message::Terminal(3, Some("ls".into())),
        ] {
            let b = m.encode().unwrap();
            assert!(panel.receive(owner, &b).is_err());
            assert_eq!(launcher.receive(owner, &b), Ok(m));
            assert!(launcher.receive(owner, &b).is_err());
        }
        let b = Message::Terminal(1, None).encode().unwrap();
        assert!(panel.receive(Owner { pid: 4, ..owner }, &b).is_err());
        assert!(panel.receive(owner, &b).is_ok());
        assert!(panel.receive(owner, &b).is_err());
    }
    #[test]
    fn a_home_copy_or_changed_manifest_cannot_receive_a_shell() {
        use sumi_bundle::catalogue::Location;
        let mut e = Entry::parse(
            Location::new(Origin::System, "Suzuri.app").unwrap(),
            include_bytes!("../../suzuri/Suzuri.app/app.toml"),
        )
        .unwrap();
        let r = Record {
            installation: [1; 32],
            manifest: e.source,
            code: [2; 32],
            id: e.manifest.application.id.clone(),
        };
        assert!(verifies(&e, &r));
        e.location.origin = Origin::Home;
        assert!(!verifies(&e, &r));
        e.location.origin = Origin::System;
        e.source[1] ^= 1;
        assert!(!verifies(&e, &r));
    }
}
