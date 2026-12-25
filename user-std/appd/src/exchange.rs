//! A scoped pair of authenticated endpoints. The issuer creates this only
//! for an ordinary client and its authorised reader. Never accept scope,
//! target, or process attribution supplied by a message body.
use crate::Owner;
use sumi_exchange::{
    Error, Peer, Result,
    semantics::{Mirror, Request, Scope, Snapshot, Surface, Synthetic},
    transfer::Ticket,
};
use sumi_proto::Stamp;
pub fn authenticate(session: u64, expected: Owner, stamp: &Stamp) -> Result<Peer> {
    let p = Peer {
        session,
        uid: stamp.uid,
        pid: stamp.pid,
        app: stamp.app,
    };
    if !p.valid() || Owner::from(stamp) != expected {
        return Err(Error::Denied);
    }
    Ok(p)
}
fn principal(session: u64, p: Owner) -> Peer {
    Peer {
        session,
        uid: p.uid,
        pid: p.pid,
        app: p.app,
    }
}
pub struct Route {
    surface: Surface,
    owner: Owner,
    reader: Owner,
    scope: Scope,
    mirror: Mirror,
    active: bool,
}
impl Route {
    pub fn new(surface: Surface, owner: Owner, reader: Owner) -> Result<Self> {
        let scope = Scope::new(
            principal(surface.session, owner),
            principal(surface.session, reader),
            surface,
        )?;
        Ok(Self {
            surface,
            owner,
            reader,
            scope,
            mirror: Mirror::new(surface),
            active: false,
        })
    }
    /// Update from an issuer decision. A protected takeover or revocation
    /// drops previously collected content before acknowledging the change.
    pub fn update(&mut self, active: bool, read: bool, invoke: bool) {
        self.active = active && (read || invoke);
        self.scope.update(active && read, active && invoke);
        if !active || (!read && !invoke) {
            self.mirror = Mirror::new(self.surface)
        }
    }
    pub fn publish(&mut self, stamp: &Stamp, s: Snapshot) -> Result<bool> {
        if !self.active {
            return Err(Error::Denied);
        }
        authenticate(self.surface.session, self.owner, stamp)?;
        self.mirror.replace(s)
    }
    pub fn inspect(&self, stamp: &Stamp) -> Result<&Snapshot> {
        let p = authenticate(self.surface.session, self.reader, stamp)?;
        self.scope
            .inspect(p, self.mirror.current().ok_or(Error::Unavailable)?)
    }
    pub fn invoke(&self, stamp: &Stamp, q: Request) -> Result<Synthetic> {
        let p = authenticate(self.surface.session, self.reader, stamp)?;
        self.scope
            .invoke(p, self.mirror.current().ok_or(Error::Unavailable)?, q)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use sumi_exchange::semantics::*;
    #[test]
    fn session_route_rejects_spoofed_jobs_and_protected_access() {
        let app = Stamp {
            uid: 7,
            pid: 1,
            app: 3,
            ..Default::default()
        };
        let reader = Stamp {
            pid: 2,
            app: 4,
            ..app
        };
        let surface = Surface {
            session: 33,
            generation: 2,
            window: 1,
        };
        let mut r = Route::new(surface, Owner::from(&app), Owner::from(&reader)).unwrap();
        let s = Snapshot {
            nodes: vec![Node {
                label: "Save".into(),
                bounds: Some(Bounds {
                    x: 1,
                    y: 3,
                    w: 120,
                    h: 24,
                }),
                focused: true,
                actions: PRESS,
                ..Node::new(3, None, Role::Button)
            }],
            ..Snapshot::new(surface, 1)
        };
        let q = s.request(3, PRESS).unwrap();
        assert!(r.publish(&app, s.clone()).is_err());
        r.update(true, true, false);
        assert!(r.publish(&reader, s.clone()).is_err());
        r.update(true, false, false);
        assert!(r.publish(&app, s.clone()).is_err());
        r.update(true, true, false);
        r.publish(&app, s).unwrap();
        assert!(r.inspect(&reader).is_ok());
        assert!(r.invoke(&reader, q).is_err());
        r.update(true, false, true);
        assert!(r.inspect(&reader).is_err());
        assert!(r.invoke(&reader, q).is_ok());
        assert!(r.invoke(&Stamp { app: 5, ..reader }, q).is_err());
        assert!(r.invoke(&Stamp { uid: 8, ..reader }, q).is_err());
        r.update(false, true, true);
        r.update(true, true, true);
        assert!(r.invoke(&reader, q).is_err());
    }
}
pub mod drag;

/// How long to wait when `windowd` is asked about the press of a copy or a paste.
/// Its proof lasts as long, from the press on, and `windowd` itself refuses an
/// older one. So nothing is allowed that was not before, and what `windowd` still
/// allows is never given up here. Nothing else is done meanwhile. A `windowd` that
/// hangs costs this much for each request, and one that is gone costs nothing.
pub const PRESS_NS: u64 = 2_000_000_000;

#[derive(Clone, Copy)]
pub struct Pending {
    pub src: Peer,
    pub dst: Peer,
    pub ticket: Ticket,
    pub until: u64,
    pub delivered: bool,
}

impl Pending {
    pub fn refused(self, peer: Peer, ticket: u64) -> bool {
        ticket == self.ticket.serial && peer == if self.delivered { self.dst } else { self.src }
    }

    /// A queued message alone is no proof that either endpoint is still open.
    pub fn live(self, now: u64, open: impl Fn(Peer) -> bool) -> bool {
        now < self.until && open(self.src) && open(self.dst)
    }
}

#[cfg(test)]
mod protected_tests {
    use sumi_exchange::{
        Peer,
        transfer::{Format, Gesture, Session, Slot},
    };

    /// `clients.rs` is only built for Sumi, so this reads its text. An app says once that it describes
    /// its windows, right at its start. Any message that nobody knows ends the app.
    #[test]
    fn every_client_may_say_that_it_describes_also_while_the_screen_is_locked() {
        let text = include_str!("driver/desktop/clients.rs");
        let (_, dispatch) = text.split_once("fn dispatch(").unwrap();
        let (early, _) = dispatch.split_once("if protected {").unwrap();
        let (_, known) = early.split_once("appd::exchange::authenticate(").unwrap();
        let taken = "if m == Clip::Describes { self.reads.describes(peer); return None; }";
        let words: Vec<_> = known.split_whitespace().collect();
        assert!(words.join(" ").contains(taken));
    }

    /// Read from the text for the same reason. `windowd` can take a while on a slow machine, and it does
    /// not answer at all if it hangs. Then the program gets its refusal, and `appd` goes on.
    #[test]
    fn windowd_has_as_long_as_the_proof_lasts_and_silence_is_a_refusal() {
        let text = include_str!("driver/desktop/clients.rs");
        let words: Vec<_> = text.split_whitespace().collect();
        let text = words.join(" ");
        let (_, asks) = text.split_once("fn message(").unwrap();
        for statement in [
            "if child.exchange(q, deadline_after(PRESS_NS)).is_err() { return self.send( peer, \
             if tagged { DragCancelled(q.serial) } else { Denied }, ); }",
            "if receiver.is_none_or(|job| job.exchange(active, p.until).is_err()) { \
             self.cancel(); return Ok(()); }",
        ] {
            assert!(asks.contains(statement), "{statement}")
        }
        assert!(text.contains("until: now.saturating_add(PRESS_NS),"));
        assert_eq!(super::PRESS_NS, 2_000_000_000, "as in windowd");
    }

    #[test]
    fn lock_revokes_primary_until_a_fresh_selection() {
        let mut s = Session::new(8, 3).unwrap();
        let src = Peer {
            session: 8,
            uid: 3,
            app: 5,
            pid: 7,
        };
        let dst = Peer {
            app: 9,
            pid: 11,
            ..src
        };
        s.primary(true);
        s.offer(src, Slot::Primary, vec![Format::Text], false)
            .unwrap();
        s.suspend();
        assert!(s.paste(dst, Gesture::Middle, false, 1).is_err());
        s.offer(src, Slot::Primary, vec![Format::Text], false)
            .unwrap();
        assert!(s.paste(dst, Gesture::Middle, false, 2).is_ok());
    }
}
