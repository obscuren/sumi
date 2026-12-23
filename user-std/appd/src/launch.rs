//! One admission path after the caller has proved a bundle identity or
//! supplied a user-authorized operation on a specific running instance.
use crate::{Instance, Intent, Profile, Refusal, Session, Ticket};
use sumi_proto::app::control::ResultCode as Code;

pub enum Destination {
    /// A freshly verified installation with all that a start needs. Only this
    /// one may start a job.
    Bundle(Profile, Option<Instance>),
    /// For the copy that runs already, see [`Session::route`]. It never starts one.
    Reuse(Profile, Option<Instance>),
    /// An action from `tell`, for an app that already runs. It never starts one.
    Running(Profile, Option<Instance>),
    /// An authenticated tray item or notification. Never restart its owner.
    Live(Instance),
}
impl<T> Session<T> {
    /// A valid but late acknowledgement is uncertain. Only a handled,
    /// uncollected reply may move focus, and never during lock or shutdown.
    pub fn can_focus(&self, id: u64) -> bool {
        self.check_launch().is_ok()
            && matches!(
                self.results.get(&id),
                Some(Some(crate::Outcome::Replied(crate::Reply::Handled)))
            )
    }

    /// Check before touching storage or publishing an installation, as well
    /// as at reservation. Pending shutdown and lock reject every source.
    pub fn check_launch(&self) -> Result<(), Code> {
        if self.locked || self.committed() {
            return Err(Code::Denied);
        }
        if self.ending.busy() {
            return Err(Code::Busy);
        }
        Ok(())
    }

    /// Where a request for an installed app goes. `check` says whether a new
    /// process may start, and only a request that would start one needs it.
    pub fn route<E>(
        &self,
        profile: Profile,
        target: Option<Instance>,
        intent: Intent,
        check: impl FnOnce() -> Result<(), E>,
    ) -> Result<Destination, E> {
        if !self.starts(profile, target, intent) {
            return Ok(Destination::Reuse(profile, target));
        }
        check()?;
        Ok(Destination::Bundle(profile, target))
    }
    /// Whether the request needs a new process, and does not just fail.
    fn starts(&self, profile: Profile, target: Option<Instance>, intent: Intent) -> bool {
        !matches!(intent, Intent::Reopen | Intent::Quit)
            && self.existing(profile, target, intent) == Ok(None)
    }

    pub fn admit(
        &mut self,
        destination: Destination,
        intent: Intent,
        now: u64,
        until: u64,
        payload: T,
    ) -> Result<Ticket, Code> {
        self.check_launch()?;
        let (profile, target) = match destination {
            Destination::Bundle(profile, target) => (profile, target),
            Destination::Reuse(profile, target) => {
                // The copy that ran has ended since.
                if self.starts(profile, target, intent) {
                    return Err(Code::Stale);
                }
                (profile, target)
            }
            Destination::Running(profile, target) => {
                if intent != Intent::Action {
                    return Err(Code::Denied);
                }
                // An app that is not ready may still be refused its start.
                if !self.live.iter().any(|(i, r)| {
                    r.handlers.is_some()
                        && r.profile.installation == profile.installation
                        && target.is_none_or(|t| t == *i)
                }) {
                    return Err(Code::Stale);
                }
                (profile, target)
            }
            Destination::Live(i) => {
                if !matches!(intent, Intent::Reopen | Intent::Quit | Intent::Action) {
                    return Err(Code::Denied);
                }
                let r = self
                    .live
                    .get(&i)
                    .filter(|r| r.handlers.is_some())
                    .ok_or(Code::Stale)?;
                (r.profile, Some(i))
            }
        };
        self.submit(profile, target, intent, now, until, payload)
            .map_err(|(why, _)| match why {
                Refusal::Busy => Code::Busy,
                Refusal::Ambiguous => Code::Ambiguous,
                Refusal::Stale => Code::Stale,
                Refusal::Expired => Code::Expired,
                Refusal::Denied | Refusal::Locked => Code::Denied,
            })
    }
}
