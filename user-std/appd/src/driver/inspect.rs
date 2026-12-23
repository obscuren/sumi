//! Three senders reach this code, each with its stamp checked first: the private
//! session issuer, Fude in a Suzuri window, and `security` (`appd::tool`).
//! A reset names an installation and its code. A place in the list is no
//! authority for it.
use super::*;
use appd::policy::{Decision, Rights, Scope, Subject, store};
use sumi_proto::app::{
    consent as bits,
    permissions::{self, Identity, Operation, Query, Record},
};
impl Driver {
    pub(super) fn permissions(&mut self, to: Handle, q: Query) -> Result<(), Error> {
        let Some(ledger) = self.access.policy.list() else {
            return Self::answer_to(to, q.serial, 0, Code::Failed);
        };
        match q.op {
            Operation::List(last) => {
                let next = appd::programs::next_installation(&self.registry, last);
                let Some((at, r)) = next else {
                    return Self::answer_to(to, q.serial, 0, Code::Stale);
                };
                let who = Subject {
                    user: self.owner.uid,
                    installation: r.installation,
                    code: r.code,
                };
                let (mut allowed, mut denied, mut live) = (0, 0, 0);
                for (_, scope, d) in ledger.records().filter(|(k, _, _)| *k == who) {
                    let bit = access::mask(&Rights::from([scope]))?;
                    match d {
                        Decision::Allow => allowed |= bit,
                        Decision::Deny => denied |= bit,
                    }
                }
                for (subject, grant) in self.access.live.values() {
                    if *subject == who {
                        live |= *grant
                    }
                }
                let mut b = [0; permissions::SIZE];
                let n = Record {
                    serial: q.serial,
                    identity: Identity {
                        installation: who.installation,
                        code: who.code,
                    },
                    system: at.origin == Origin::System,
                    directory: &at.directory,
                    allowed,
                    denied,
                    live,
                }
                .encode(&mut b)
                .map_err(|_| Error::Invalid)?;
                channel_write(to, &b[..n], &[])
            }
            Operation::Reset(id, mask) => {
                let who = Subject {
                    user: self.owner.uid,
                    installation: id.installation,
                    code: id.code,
                };
                if !self
                    .registry
                    .entries()
                    .any(|(_, r)| r.code == who.code && r.installation == who.installation)
                {
                    return Self::answer_to(to, q.serial, 0, Code::Stale);
                }
                let scopes = [
                    (bits::OVERLAY, Scope::Overlay),
                    (bits::GEOMETRY, Scope::Geometry(None)),
                    (bits::BACKGROUND, Scope::Desktop),
                ]
                .into_iter()
                .filter_map(|(bit, s)| (bit & mask != 0).then_some(s))
                .collect();
                let saved = self.access.policy.reset_scopes(who, &scopes, |ledger| {
                    store::save(&self.access.dir, &self.registry, ledger).is_ok()
                });
                self.narrow(saved.then_some((who, mask)));
                Self::answer_to(
                    to,
                    q.serial,
                    0,
                    if saved { Code::Reset } else { Code::Failed },
                )
            }
        }
    }
    pub(super) fn narrow(&mut self, filter: Option<(Subject, u16)>) {
        // A reset (including replacement during a scan) invalidates every
        // policy review. Release the matching protected display and settle
        // both kinds of callers before acknowledging revocation.
        self.cancel_optional();
        if let Some(p) = self.access.pending.take() {
            self.broker.reject(p.ticket.instance, Outcome::Cancelled);
        }
        let mut failed = Vec::new();
        for (i, (subject, grant)) in &mut self.access.live {
            let remove = match filter {
                Some((who, _)) if *subject != who => continue,
                Some((_, m)) => m,
                None => bits::ALL,
            };
            if *grant & remove == 0 {
                continue;
            }
            *grant &= !remove;
            if self
                .children
                .get(i)
                .is_none_or(|c| c.restrict(*grant).is_err())
            {
                failed.push(*i)
            }
        }
        for i in failed {
            self.retire(i)
        }
    }
}
