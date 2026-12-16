//! A scoped pair of authenticated endpoints. The issuer creates this only
//! for an ordinary client and its authorised reader. Never accept scope,
//! target, or process attribution supplied by a message body.
use crate::Owner;
use sumi_exchange::{
    Error, Peer, Result,
    semantics::{Mirror, Request, Scope, Snapshot, Surface, Synthetic},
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
    pub fn inspect(&self, stamp: &Stamp) -> Result<Vec<u8>> {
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
            surface,
            revision: 1,
            nodes: vec![Node {
                id: 3,
                parent: None,
                role: Role::Button,
                label: "Save".into(),
                value: None,
                bounds: Bounds {
                    x: 1,
                    y: 3,
                    w: 120,
                    h: 24,
                },
                enabled: true,
                focused: true,
                actions: PRESS,
            }],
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
