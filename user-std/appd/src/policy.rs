//! Consent decisions never depend on an app's display strings. Only the
//! broker constructs requests from verified manifests and caller grants.
pub mod review;
pub mod store;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use sumi_bundle::{code::Digest, installation::Record};
use sumi_proto::app::Instance;
// store persists three independent decisions per registered installation:
// overlay, desktop, and geometry. Both counts are encoded as u16.
const MAX_RECORDS: usize = 3 * sumi_bundle::installation::MAX_INSTALLATIONS;
const _: () = assert!(MAX_RECORDS <= u16::MAX as usize);
const MAX_REVIEWS: usize = 8;
const WINDOW: u64 = 30_000_000_000;
pub type Rights = BTreeSet<Scope>;
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Subject {
    pub user: u32,
    pub installation: Digest,
    pub code: Digest,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Scope {
    Overlay,
    Desktop,
    Geometry(Option<Digest>),
    Titles(Option<Digest>),
    Manage {
        target: Option<Digest>,
        operation: u8,
    },
    Hotkey {
        key: u16,
        modifiers: u16,
    },
    Home,
    Traditional,
}
impl Scope {
    fn covers(self, requested: Self) -> bool {
        use Scope::*;
        self == requested
            || match (self, requested) {
                (Geometry(None), Geometry(_)) | (Titles(None), Titles(_)) => true,
                (
                    Manage {
                        target: None,
                        operation: a,
                    },
                    Manage { operation: b, .. },
                ) => a == b,
                _ => false,
            }
    }
    fn valid(self) -> bool {
        match self {
            Self::Manage { operation, .. } => (sumi_proto::window::desktop::ACTIVATE
                ..=sumi_proto::window::desktop::CLOSE)
                .contains(&operation),
            Self::Hotkey { key, modifiers } => key != 0 && modifiers != 0,
            _ => true,
        }
    }
}
fn covers(all: &Rights, need: &Rights) -> bool {
    need.iter().all(|n| all.iter().any(|g| g.covers(*n)))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Once,
    Remember,
    Deny,
    Cancel,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    pub(crate) choices: BTreeMap<(Subject, Scope), Decision>,
}
impl Ledger {
    pub fn records(&self) -> impl Iterator<Item = (Subject, Scope, Decision)> + '_ {
        self.choices.iter().map(|(&(s, g), &d)| (s, g, d))
    }
    fn get(&self, who: Subject, scope: Scope) -> Option<Decision> {
        let mut answer = None;
        for (subject, grant, d) in self.records() {
            if subject != who {
                continue;
            }
            if d == Decision::Deny && (grant.covers(scope) || scope.covers(grant)) {
                return Some(Decision::Deny);
            }
            if grant.covers(scope) {
                answer = Some(d)
            }
        }
        answer
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub who: Subject,
    pub instance: Instance,
    pub manifest: Digest,
    pub requested: Rights,
    pub declared: Rights,
    pub ceiling: Rights,
    pub interactive: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Review {
    pub session: u64,
    pub number: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Response {
    Allowed(Rights),
    Denied,
    Cancelled,
    Busy,
    Storage,
    Stale,
    Review(Review),
    Joined(Review),
}
struct Pending {
    check: Check,
    missing: Rights,
    expires: u64,
}
pub struct Policy {
    user: u32,
    session: u64,
    next: u64,
    choices: Option<Ledger>,
    reviews: BTreeMap<Review, Pending>,
    recent: VecDeque<(u64, Subject)>,
}
impl Policy {
    pub fn new(user: u32, session: u64, choices: Option<Ledger>) -> Self {
        Self {
            user,
            session,
            next: 0,
            choices,
            reviews: BTreeMap::new(),
            recent: VecDeque::new(),
        }
    }
    pub fn list(&self) -> Option<&Ledger> {
        self.choices.as_ref()
    }
    /// None selects scratch data in the disposable fixture only. Even
    /// apps requesting no extra rights need a durable installation on login.
    pub fn data_root<'a>(
        &self,
        desktop: bool,
        directory: &'a std::path::Path,
    ) -> Result<Option<&'a std::path::Path>, Response> {
        match (&self.choices, desktop) {
            (Some(_), _) => Ok(Some(directory)),
            (None, false) => Ok(None),
            (None, true) => Err(Response::Storage),
        }
    }

    /// The driver has one protected prompt. Drop a pending review when
    /// its installation cannot be verified, without altering saved choices.
    pub fn cancel_subject(&mut self, who: Subject) -> bool {
        let before = self.reviews.len();
        self.reviews.retain(|_, p| p.check.who != who);
        self.reviews.len() != before
    }

    pub fn pending(&self, id: Review) -> Option<(&Check, &Rights)> {
        self.reviews.get(&id).map(|p| (&p.check, &p.missing))
    }
    pub fn storage_lost(&mut self) {
        self.choices = None;
        self.cancel_all()
    }
    pub fn cancel_all(&mut self) {
        self.reviews.clear()
    }
    pub fn retire(&mut self, i: Instance) {
        self.reviews.retain(|_, p| p.check.instance != i)
    }
    pub fn check(&mut self, q: Check, now: u64) -> Response {
        if self.session == 0
            || q.instance.session != self.session
            || q.instance.serial == 0
            || q.who.user != self.user
            || q.requested.len() > 64
            || !q.requested.iter().all(|s| s.valid())
            || !covers(&q.declared, &q.requested)
            || !covers(&q.ceiling, &q.requested)
        {
            return Response::Denied;
        }
        if q.requested.is_empty() {
            return Response::Allowed(q.requested);
        }
        let Some(choices) = &self.choices else {
            return Response::Storage;
        };
        let mut missing = Rights::new();
        for &s in &q.requested {
            match choices.get(q.who, s) {
                Some(Decision::Deny) => return Response::Denied,
                Some(Decision::Allow) => (),
                None => {
                    missing.insert(s);
                }
            }
        }
        if missing.is_empty() {
            return Response::Allowed(q.requested);
        }
        if !q.interactive {
            return Response::Denied;
        }
        // Every offered choice, including a remembered denial, must fit.
        // A successful ledger change supersedes other pending reviews, so
        // their missing scopes do not need additional reservations here.
        if choices.choices.len() + missing.len() > MAX_RECORDS {
            return Response::Busy;
        }
        self.reviews.retain(|_, p| p.expires > now);
        if let Some((&id, _)) = self.reviews.iter().find(|(_, p)| p.check == q) {
            return Response::Joined(id);
        }
        self.recent.retain(|(t, _)| now.saturating_sub(*t) < WINDOW);
        if self.reviews.len() >= MAX_REVIEWS
            || self.recent.len() >= 6
            || self
                .recent
                .iter()
                .filter(|(_, s)| s.installation == q.who.installation)
                .count()
                >= 2
        {
            return Response::Busy;
        }
        let Some(number) = self.next.checked_add(1) else {
            return Response::Busy;
        };
        self.next = number;
        let id = Review {
            session: self.session,
            number,
        };
        self.recent.push_back((now, q.who));
        self.reviews.insert(
            id,
            Pending {
                check: q,
                missing,
                expires: now.saturating_add(120_000_000_000),
            },
        );
        Response::Review(id)
    }
    fn commit(&mut self, next: Ledger, save: impl FnOnce(&Ledger) -> bool) -> bool {
        if next.choices.len() > MAX_RECORDS {
            return false;
        }
        self.reviews.clear();
        if !save(&next) {
            self.choices = None;
            return false;
        }
        self.choices = Some(next);
        true
    }
    pub fn answer(
        &mut self,
        id: Review,
        current: &Check,
        choice: Choice,
        now: u64,
        save: impl FnOnce(&Ledger) -> bool,
    ) -> Response {
        let Some(p) = self.reviews.remove(&id) else {
            return Response::Stale;
        };
        if &p.check != current || p.expires <= now {
            return Response::Stale;
        }
        let Some(ledger) = &self.choices else {
            return Response::Storage;
        };
        match choice {
            Choice::Cancel => return Response::Cancelled,
            Choice::Once => (),
            Choice::Remember | Choice::Deny => {
                let mut next = ledger.clone();
                let decision = if choice == Choice::Remember {
                    Decision::Allow
                } else {
                    Decision::Deny
                };
                for s in p.missing {
                    next.choices.insert((p.check.who, s), decision);
                }
                if !self.commit(next, save) {
                    return Response::Storage;
                }
                if decision == Decision::Deny {
                    return Response::Denied;
                }
            }
        }
        Response::Allowed(p.check.requested)
    }
    /// Saves without the choices for `gone`, whose place another app takes. Unlike
    /// [`Self::reset`] it changes nothing here if that fails. Without a store there is
    /// nothing to save.
    pub(crate) fn replace(
        &mut self,
        gone: Option<&Record>,
        save: impl FnOnce(&Ledger) -> bool,
    ) -> bool {
        let Some(mut next) = self.choices.clone() else {
            return true;
        };
        if let Some(r) = gone {
            next.choices
                .retain(|(s, _), _| (s.installation, s.code) != (r.installation, r.code));
        }
        if !save(&next) {
            return false;
        }
        self.reviews.clear();
        self.choices = Some(next);
        true
    }
    /// The caller must intersect all live connections before acknowledging
    /// revocation. A failed save disables every extra until storage recovers.
    pub fn reset(
        &mut self,
        who: Subject,
        scope: Option<Scope>,
        save: impl FnOnce(&Ledger) -> bool,
    ) -> bool {
        if who.user != self.user {
            return false;
        }
        let Some(mut next) = self.choices.clone() else {
            return false;
        };
        next.choices
            .retain(|(s, g), _| *s != who || scope.is_some_and(|r| !r.covers(*g) && !g.covers(r)));
        self.commit(next, save)
    }
    /// One durable write for all selected scopes. Other decisions survive.
    pub fn reset_scopes(
        &mut self,
        who: Subject,
        scopes: &Rights,
        save: impl FnOnce(&Ledger) -> bool,
    ) -> bool {
        if who.user != self.user || scopes.is_empty() || !scopes.iter().all(|s| s.valid()) {
            return false;
        }
        let Some(mut next) = self.choices.clone() else {
            return false;
        };
        next.choices
            .retain(|(s, g), _| *s != who || !scopes.iter().any(|r| r.covers(*g) || g.covers(*r)));
        self.commit(next, save)
    }
    /// Only an authenticated update with proven continuity may call this.
    pub fn update(
        &mut self,
        old: Subject,
        new: Subject,
        declared: &Rights,
        save: impl FnOnce(&Ledger) -> bool,
    ) -> bool {
        if old.installation != new.installation || old.user != new.user || old.user != self.user {
            return false;
        }
        let Some(old_choices) = &self.choices else {
            return false;
        };
        let mut next = old_choices.clone();
        next.choices
            .retain(|(who, _), _| *who != old && *who != new);
        for (who, g, d) in old_choices.records() {
            if who == old && (d == Decision::Deny || declared.contains(&g)) {
                next.choices.insert((new, g), d);
            }
        }
        self.commit(next, save)
    }
}
#[cfg(test)]
mod tests;
