//! A shell subtree is a special grant. Bind it to a system installation
//! selected by the login owner, never to a label or a catalogue search.
use crate::Owner;
use sumi_bundle::{
    catalogue::{Entry, Origin},
    installation::Record,
};
use sumi_exchange::{Error, Result, program::Message};

/// What the view of a terminal started on the desktop keeps of `appd`'s own, for its shell and
/// everything the shell starts. `/svc/net` and `/svc/dns` are there as in a console session's
/// view (ruling R8), and so is `/svc/model`, for `ask` (assistant design §4.1). `appd`'s own view
/// ([`sumi_config::session_view::DESKTOP_VIEW`], which `init` makes) holds every path here that is
/// bound; [`sumi_config::session_view::bound_or_all`] leaves the others out, without which the
/// derive would fail. The shell components and the other applications `appd` launches start from an
/// empty view instead ([`ORDINARY`]).
pub const VIEW: &[&str] = &[
    "/bin",
    "/usr",
    "/applications",
    "/sys",
    "/etc",
    "/home",
    "/tmp",
    "/svc/accounts",
    "/svc/privilege",
    "/svc/net",
    "/svc/dns",
    "/svc/model",
];
/// What the view of any other application keeps of `appd`'s own: nothing. It has only what is
/// added to it (its data, scratch and resources).
pub const ORDINARY: &[&str] = &[];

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
    pub fn launcher_owner(&self, owner: Owner) -> bool {
        self.owner == owner && self.role == Role::Launcher
    }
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
    fn receive(&mut self, owner: Owner, packet: &[u8]) -> Result<Message> {
        if owner != self.owner {
            return Err(Error::Invalid);
        }
        let request = Message::decode(packet)?;
        if request.serial() <= self.last
            || matches!(request, Message::List(..))
            || (self.role == Role::Panel
                && !matches!(
                    request,
                    Message::Terminal(_, None) | Message::Shortcut(_) | Message::Session(..)
                ))
            || (self.role != Role::Panel
                && matches!(request, Message::Shortcut(_) | Message::Session(..)))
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

/// The narrow launch connection contains no issuer methods. Resolve keys
/// against this connection's last complete scan. Only the pinned system
/// installation can select a shell profile.
#[derive(Debug, PartialEq, Eq)]
pub enum Selection {
    Session(sumi_exchange::program::SessionAction),
    Scan,
    Ordinary(crate::programs::Choice),
    Terminal(Option<String>),
    Shortcut,
}
impl<T> crate::Session<T> {
    pub fn receive_program(
        &self,
        route: &mut Route,
        book: &crate::programs::Book,
        owner: Owner,
        packet: &[u8],
        terminal: Option<(&Entry, &Record)>,
    ) -> Result<(
        u64,
        core::result::Result<Selection, sumi_proto::app::control::ResultCode>,
    )> {
        let request = route.receive(owner, packet)?;
        Ok((
            request.serial(),
            self.program(route, book, request, terminal),
        ))
    }

    fn program(
        &self,
        route: &Route,
        book: &crate::programs::Book,
        request: Message,
        terminal: Option<(&Entry, &Record)>,
    ) -> core::result::Result<Selection, sumi_proto::app::control::ResultCode> {
        use sumi_proto::app::control::ResultCode as Code;
        if self.locked || self.committed() || route.owner.uid != self.user {
            return Err(Code::Denied);
        }
        if self.preparing().is_some() {
            return Err(Code::Busy);
        }
        if route.last != request.serial() || request.serial() == 0 {
            return Err(Code::Stale);
        }
        let system = terminal.filter(|(e, r)| verifies(e, r));
        match request {
            Message::Scan(_) if route.role == Role::Launcher => Ok(Selection::Scan),
            Message::Open(_, id) if route.role == Role::Launcher => {
                let choice = book.select(id).ok_or(Code::Stale)?;
                if let Some((e, r)) = system
                    && choice.location == e.location
                {
                    return if choice.matches(e, r.code) {
                        Ok(Selection::Terminal(None))
                    } else {
                        Err(Code::Stale)
                    };
                }
                if choice.location.origin == Origin::System && system.is_none() {
                    return Err(Code::Denied);
                }
                Ok(Selection::Ordinary(choice.clone()))
            }
            Message::Session(_, kind) if system.is_some() && route.role == Role::Panel => {
                Ok(Selection::Session(kind))
            }
            Message::Shortcut(_) if system.is_some() && route.role == Role::Panel => {
                Ok(Selection::Shortcut)
            }
            Message::Terminal(_, draft)
                if system.is_some() && (draft.is_none() || route.role == Role::Launcher) =>
            {
                Ok(Selection::Terminal(draft))
            }
            _ => Err(Code::Denied),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Ruling R8: the network services, and beside them the model service (assistant design
    /// §4.1), the files and the two services the terminal always had.
    #[test]
    fn desktop_terminal_view_keeps_the_network() {
        assert_eq!(
            VIEW,
            [
                "/bin",
                "/usr",
                "/applications",
                "/sys",
                "/etc",
                "/home",
                "/tmp",
                "/svc/accounts",
                "/svc/privilege",
                "/svc/net",
                "/svc/dns",
                "/svc/model",
            ]
        );
    }
    /// The model service costs time and money and gets whatever it is asked, so of what the
    /// desktop starts only a terminal has it, for `ask`. The other applications and the shell's
    /// components start from an empty view, and an application's additions do not name it.
    #[test]
    fn only_a_terminal_gets_the_model() {
        assert!(VIEW.contains(&"/svc/model"));
        assert!(ORDINARY.is_empty());
        // `files.rs`, which makes those applications' views, builds only for Sumi, and so does
        // `desktop.rs`, which makes a terminal's and the components'. Their text shows that each view
        // keeps its list and no other.
        let files: String = include_str!("files.rs").split_whitespace().collect();
        let derives: Vec<_> = files.split("ns::derive(").skip(1).collect();
        assert_eq!(derives.len(), 1);
        assert!(derives[0].starts_with("root,appd::terminal::ORDINARY,&adds,"));

        let desktop = include_str!("driver/desktop.rs");
        let desktop: String = desktop.split_whitespace().collect();
        let derives: Vec<_> = desktop.split("ns::derive(").skip(1).collect();
        assert_eq!(derives.len(), 2);
        assert!(derives[0].starts_with("self.view,&keep,&[],"));
        assert!(derives[1].starts_with("self.view,&[],&[],"));
        let keep = "let(keep,..)=session_view::bound_or_all(appd::terminal::VIEW,look);";
        assert!(desktop.contains(keep));
        // `appd`'s own list, with two `/admin` nodes more.
        assert!(!desktop.contains("DESKTOP_VIEW"));
    }
    /// Assistant plan, decision 8: what is not bound is left out, so a terminal starts without it.
    #[test]
    fn a_terminal_starts_without_the_services_that_are_not_there() {
        use sumi_config::session_view::{OPTIONAL, bound};
        let (kept, missing) = bound(VIEW, |_| Vec::new());
        assert_eq!(
            missing,
            ["/svc/privilege", "/svc/net", "/svc/dns", "/svc/model"]
        );
        let stay: Vec<_> = VIEW
            .iter()
            .filter(|path| !OPTIONAL.iter().any(|(_, optional)| optional == *path))
            .copied()
            .collect();
        assert_eq!(kept, stay);
    }
    /// A terminal gets only what `appd` has, and neither of the two nodes that are `appd`'s
    /// alone.
    #[test]
    fn the_terminal_view_is_within_appds() {
        use sumi_config::session_view::DESKTOP_VIEW;
        for path in VIEW {
            assert!(DESKTOP_VIEW.contains(path), "{path}");
        }
        for path in ["/admin/window/admission", "/admin/display/consent"] {
            assert!(
                DESKTOP_VIEW.contains(&path) && !VIEW.contains(&path),
                "{path}"
            );
        }
        assert!(!VIEW.iter().any(|path| path.starts_with("/admin")));
    }
    #[test]
    fn label_aliases_stale_keys_and_lock_cannot_open_a_system_shell() {
        use crate::programs::Book;
        use sumi_bundle::catalogue::Location;
        use sumi_proto::app::control::ResultCode as Code;
        let app = Entry::parse(
            Location::new(Origin::System, "Suzuri.app").unwrap(),
            include_bytes!("../../suzuri/Suzuri.app/app.toml"),
        )
        .unwrap();
        let mut alias = app.clone();
        alias.location.origin = Origin::Home;
        let mut record = Record {
            installation: [3; 32],
            id: app.manifest.application.id.clone(),
            manifest: app.source,
            code: [1; 32],
        };
        let mut book = Book::default();
        let rows = book
            .refresh(vec![(&app, Some(record.code)), (&alias, Some(record.code))])
            .unwrap();
        let owner = Owner {
            uid: 7,
            app: 2,
            pid: 3,
        };
        let mut route = Route::new(owner, Role::Launcher).unwrap();
        let mut session = crate::Session::<()>::new(6, 7).unwrap();
        let mut select = |s: &crate::Session<()>, n, id, r: &Record| {
            let q = route
                .receive(owner, &Message::Open(n, id).encode().unwrap())
                .unwrap();
            s.program(&route, &book, q, Some((&app, r)))
        };
        assert!(matches!(
            select(&session, 1, rows[1].id, &record),
            Ok(Selection::Ordinary(_))
        ));
        assert_eq!(
            select(&session, 2, rows[0].id, &record),
            Ok(Selection::Terminal(None))
        );
        assert_eq!(select(&session, 3, 200, &record), Err(Code::Stale));
        record.code[0] ^= 1;
        assert_eq!(select(&session, 4, rows[0].id, &record), Err(Code::Stale));
        assert!(session.lock(true).is_empty());
        assert_eq!(select(&session, 5, rows[0].id, &record), Err(Code::Denied));
    }

    #[test]
    fn launcher_accepts_an_ordinary_boot_entry_without_terminal_authority() {
        use sumi_bundle::catalogue::Location;
        let terminal = Entry::parse(
            Location::new(Origin::System, "Suzuri.app").unwrap(),
            include_bytes!("../../suzuri/Suzuri.app/app.toml"),
        )
        .unwrap();
        let other = Entry::parse(
            Location::new(Origin::System, "Notes.app").unwrap(),
            include_bytes!("../../sumi-bundle/fixtures/Notes.app/app.toml"),
        )
        .unwrap();
        let r = Record {
            installation: [4; 32],
            id: terminal.manifest.application.id.clone(),
            manifest: terminal.source,
            code: [5; 32],
        };
        let mut book = crate::programs::Book::default();
        let row = book
            .refresh(vec![(&other, Some([6; 32]))])
            .unwrap()
            .remove(0);
        let owner = Owner {
            uid: 7,
            app: 2,
            pid: 3,
        };
        let mut route = Route::new(owner, Role::Launcher).unwrap();
        let session = crate::Session::<()>::new(6, 7).unwrap();
        let (_, selection) = session
            .receive_program(
                &mut route,
                &book,
                owner,
                &Message::Open(1, row.id).encode().unwrap(),
                Some((&terminal, &r)),
            )
            .unwrap();
        let Selection::Ordinary(choice) = selection.unwrap() else {
            panic!()
        };
        assert!(choice.matches(&other, [6; 32]));
        assert!(!choice.matches(&terminal, r.code));
        assert!(!choice.matches(&other, [7; 32]));
    }
    #[test]
    fn queued_launcher_requests_cannot_follow_replacements_across_a_watch_rescan() {
        use crate::programs::Book;
        use sumi_bundle::catalogue::Location;
        use sumi_proto::app::control::ResultCode as Code;

        let at = Location::new(Origin::Home, "Notes.app").unwrap();
        let data = include_str!("../../sumi-bundle/fixtures/Notes.app/app.toml");
        let original = Entry::parse(at.clone(), data.as_bytes()).unwrap();
        let updated = Entry::parse(at, data.replace("1.0", "1.1").as_bytes()).unwrap();
        let owner = Owner {
            uid: 7,
            app: 2,
            pid: 3,
        };
        let session = crate::Session::<()>::new(6, 7).unwrap();
        let code = [1; 32];
        for (replacement, digest) in [(&original, [2; 32]), (&updated, code)] {
            let mut route = Route::new(owner, Role::Launcher).unwrap();
            let mut book = Book::default();
            let old = book
                .publish(vec![(&original, Some(code), Some([3; 32]))], vec![])
                .unwrap()[0]
                .id;
            let mut deliver = |book: &Book, serial, id| {
                let packet = Message::Open(serial, id).encode().unwrap();
                session
                    .receive_program(&mut route, book, owner, &packet, None)
                    .unwrap()
                    .1
            };

            // Before the watch fires, submit must compare the delivered
            // choice against the freshly parsed manifest and pinned code.
            let Selection::Ordinary(choice) = deliver(&book, 1, old).unwrap() else {
                panic!()
            };
            assert!(choice.matches(&original, code));
            assert!(!choice.matches(replacement, digest));

            book.invalidate();
            assert_eq!(deliver(&book, 2, old), Err(Code::Stale));
            let new = book
                .publish(vec![(replacement, Some(digest), Some([4; 32]))], vec![])
                .unwrap()[0]
                .id;
            assert_eq!(deliver(&book, 3, old), Err(Code::Stale));
            let Selection::Ordinary(current) = deliver(&book, 4, new).unwrap() else {
                panic!()
            };
            assert!(current.matches(replacement, digest));
            assert_eq!(current.installation, Some([4; 32]));
        }
    }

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
        let b = Message::Shortcut(4).encode().unwrap();
        assert!(launcher.receive(owner, &b).is_err());
        assert_eq!(panel.receive(owner, &b), Ok(Message::Shortcut(4)));
        let msg = Message::Session(5, sumi_exchange::program::SessionAction::Shutdown);
        let wire = msg.encode().unwrap();
        assert!(launcher.receive(owner, &wire).is_err());
        assert_eq!(panel.receive(owner, &wire), Ok(msg));
        assert!(panel.receive(owner, &wire).is_err());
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

/// Only labels and opaque choices cross the launcher/panel boundary.
/// Panel revisions never repeat, even if a replacement launcher starts
/// again at one. Catalogue invalidation clears visible choices immediately.
#[derive(Default)]
pub struct Pins {
    generation: u64,
    revision: u64,
    names: Vec<String>,
}
impl Pins {
    pub fn publish(&mut self, revision: u64, names: Vec<String>) -> Result<()> {
        if revision <= self.revision {
            return Err(Error::Invalid);
        }
        self.generation = self.generation.checked_add(1).ok_or(Error::Invalid)?;
        self.revision = revision;
        self.names = names;
        Ok(())
    }
    pub fn clear(&mut self, disconnected: bool) -> bool {
        let changed = !self.names.is_empty() || (disconnected && self.revision != 0);
        if disconnected {
            self.revision = 0;
        }
        self.names.clear();
        changed
    }
    pub fn snapshot(&self) -> sumi_exchange::program::Menu {
        sumi_exchange::program::Menu::Pins(
            if self.revision == 0 {
                0
            } else {
                self.generation
            },
            self.names.clone(),
        )
    }
    pub fn choice(
        &self,
        revision: u64,
        index: u16,
        remove: bool,
    ) -> Option<sumi_exchange::program::Menu> {
        (revision == self.generation && usize::from(index) < self.names.len()).then_some(
            sumi_exchange::program::Menu::Choose(self.revision, index, remove),
        )
    }
}
#[test]
fn old_panel_choice_cannot_select_a_replacement_launcher_pin() {
    use sumi_exchange::program::Menu;
    let mut p = Pins::default();
    p.publish(5, vec!["Edit".into()]).unwrap();
    assert_eq!(p.choice(1, 0, true), Some(Menu::Choose(5, 0, true)));
    assert_eq!(p.choice(1, 1, false), None);
    p.clear(false);
    assert_eq!(p.choice(1, 0, false), None);
    assert!(p.publish(5, vec![]).is_err());
    assert_eq!(p.snapshot(), Menu::Pins(1, vec![]));
    assert!(p.clear(true));
    assert_eq!(p.snapshot(), Menu::Pins(0, vec![]));
    p.publish(1, vec!["Other".into()]).unwrap();
    assert_eq!(p.choice(1, 0, false), None);
    assert_eq!(p.choice(2, 0, false), Some(Menu::Choose(1, 0, false)));
}
