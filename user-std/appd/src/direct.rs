//! The login owner issues a grant for one live shell channel. The child
//! must independently prove its kernel identity before a lease is bound.
use super::{Owner, Refusal, Session};
use sumi_proto::app::Instance;
#[derive(Debug)]
pub struct Grant {
    session: u64,
    epoch: u64,
    app: u64,
    host: Option<Instance>,
    shell: Option<Owner>,
}
#[derive(Debug)]
pub struct Child {
    epoch: u64,
    session: u64,
    owner: Owner,
}
impl<T> Session<T> {
    fn unlocked(&self) -> Result<(), Refusal> {
        if self.locked || self.committed() || self.direct_epoch == 0 {
            return Err(Refusal::Locked);
        }
        if self.ending.busy() {
            return Err(Refusal::Busy);
        }
        Ok(())
    }
    /// Call only for the private Fude channel of a verified terminal.
    pub fn terminal_grant(&self, i: Instance) -> Result<Grant, Refusal> {
        self.unlocked()?;
        let owner = self
            .live
            .get(&i)
            .and_then(|r| r.owner)
            .ok_or(Refusal::Stale)?;
        Ok(Grant {
            session: self.generation,
            epoch: self.direct_epoch,
            app: owner.app,
            host: Some(i),
            shell: None,
        })
    }
    /// A trusted login coordinator must attest the console incarnation and
    /// the exact graphical session selected by the user. No UID discovery.
    pub fn console_grant(
        &self,
        shell: Owner,
        console: u64,
        approved: Option<(u64, u64)>,
    ) -> Result<Grant, Refusal> {
        self.unlocked()?;
        if shell.uid != self.user
            || shell.pid == 0
            || shell.app == 0
            || console == 0
            || approved != Some((console, self.generation))
        {
            return Err(Refusal::Denied);
        }
        Ok(Grant {
            session: self.generation,
            epoch: self.direct_epoch,
            app: shell.app,
            host: None,
            shell: Some(shell),
        })
    }
    fn validate(&self, g: &Grant) -> Result<(), Refusal> {
        self.unlocked()?;
        if self.generation != g.session
            || self.direct_epoch != g.epoch
            || g.host.is_some_and(|i| {
                self.live
                    .get(&i)
                    .and_then(|r| r.owner)
                    .is_none_or(|o| o.app != g.app)
            })
        {
            return Err(Refusal::Stale);
        }
        Ok(())
    }
    pub fn offer_child(&self, g: &mut Grant, sender: Owner, pid: u64) -> Result<Child, Refusal> {
        self.validate(g)?;
        if sender.uid != self.user
            || sender.app != g.app
            || sender.pid == 0
            || g.shell.is_some_and(|s| sender != s)
            || pid == 0
            || pid == sender.pid
            || self
                .live
                .values()
                .any(|r| r.owner.is_some_and(|o| o.pid == pid || o.pid == sender.pid))
        {
            return Err(Refusal::Denied);
        }
        g.shell = Some(sender);
        Ok(Child {
            epoch: g.epoch,
            session: g.session,
            owner: Owner { pid, ..sender },
        })
    }
    pub fn redeem_child(&self, g: &Grant, child: Child, sender: Owner) -> Result<(), Refusal> {
        self.validate(g)?;
        if g.epoch != child.epoch
            || g.session != child.session
            || sender != child.owner
            || g.app != sender.app
            || sender.uid != self.user
        {
            return Err(Refusal::Denied);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn owner(pid: u64) -> Owner {
        Owner {
            app: 23,
            pid,
            uid: 7,
        }
    }
    #[test]
    fn explicit_console_targets_do_not_survive_lock_or_cross_sessions() {
        let mut s = Session::<()>::new(12, 7).unwrap();
        for target in [None, Some((5, 11)), Some((4, 12))] {
            assert!(s.console_grant(owner(1), 5, target).is_err());
        }
        assert!(
            s.console_grant(Owner { uid: 8, ..owner(1) }, 5, Some((5, 12)))
                .is_err()
        );
        let mut g = s.console_grant(owner(1), 5, Some((5, 12))).unwrap();
        let child = s.offer_child(&mut g, owner(1), 2).unwrap();
        assert!(s.lock(true).is_empty());
        assert_eq!(s.redeem_child(&g, child, owner(2)), Err(Refusal::Locked));
        assert!(s.console_grant(owner(1), 5, Some((5, 12))).is_err());
        assert!(s.lock(false).is_empty());
        assert!(s.offer_child(&mut g, owner(1), 3).is_err());
    }
    #[test]
    fn siblings_cannot_swap_channels_or_issue_grants() {
        let s = Session::<()>::new(12, 7).unwrap();
        let mut g = s.console_grant(owner(1), 5, Some((5, 12))).unwrap();
        let a = s.offer_child(&mut g, owner(1), 2).unwrap();
        let b = s.offer_child(&mut g, owner(1), 3).unwrap();
        assert!(s.offer_child(&mut g, owner(2), 4).is_err());
        assert_eq!(s.redeem_child(&g, b, owner(2)), Err(Refusal::Denied));
        assert_eq!(s.redeem_child(&g, a, owner(2)), Ok(()));
    }
}
