//! An app may request an optional capability on a foreground input gesture.
//! The client reply uses a separate asynchronous channel. Authority is
//! applied on the original authenticated window lease, never on this handle.
use super::*;
use crate::consent::Prompt;
use appd::policy::{Check, Choice, Response, Review, Rights, Scope, store};
use sumi_bundle::catalogue::Entry;
use sumi_proto::{
    app::{consent as wire, permissions::Request},
    window::admission::{CONFIRM, PROVE},
};
pub(super) struct Optional {
    pub check: Check,
    id: Review,
    request: Request,
    reply: OwnedHandle,
    prompt: Prompt,
    pub deadline: u64,
}
fn answer(i: Instance, q: Request, h: OwnedHandle, result: Code) {
    let mut b = [0; 64];
    if let Ok(n) = (Answer {
        serial: q.serial,
        instance: i.serial,
        result,
    })
    .encode(&mut b)
    {
        let _ = channel_write(raw(&h), &b[..n], &[]);
    }
}
fn current(root: Handle, view: Handle, e: &Entry, check: &Check) -> bool {
    pin(root, view, e, 8 << 20, deadline_after(STARTUP))
        .is_ok_and(|set| set.digest() == check.who.code && set.source() == check.manifest)
}
impl Driver {
    fn apply(&mut self, i: Instance, q: Request) -> Code {
        if self
            .children
            .get(&i)
            .is_some_and(|c| c.optional(CONFIRM, q).is_ok())
            && let Some((_, mask)) = self.access.live.get_mut(&i)
        {
            *mask |= q.rights;
            Code::Handled
        } else {
            // A lost confirmation can mean windowd already applied the grant.
            self.retire(i);
            Code::Lost
        }
    }
    fn begin_optional(
        &mut self,
        i: Instance,
        q: Request,
    ) -> Result<Option<(Check, Review, Prompt)>, Code> {
        if self.access.pending.is_some() || self.access.optional.is_some() {
            return Err(Code::Busy);
        }
        if !self
            .broker
            .running()
            .any(|(key, _, ready)| key == i && ready)
        {
            return Err(Code::Denied);
        }
        let &(who, _) = self.access.live.get(&i).ok_or(Code::Stale)?;
        let entry = self.access.entries.get(&i).ok_or(Code::Stale)?;
        let options = &entry.manifest.permissions.optional;
        let mut requested = Rights::new();
        let mut explanations = Vec::new();
        for (bit, name, scope) in [
            (wire::OVERLAY, "overlay", Scope::Overlay),
            (wire::BACKGROUND, "desktop", Scope::Desktop),
            (wire::GEOMETRY, "geometry", Scope::Geometry(None)),
        ] {
            if q.rights & bit != 0 {
                explanations.push(options.get(name).ok_or(Code::Denied)?.as_str());
                requested.insert(scope);
            }
        }
        if access::mask(&requested).ok() != Some(q.rights) {
            return Err(Code::Denied);
        }
        self.children
            .get(&i)
            .ok_or(Code::Stale)?
            .optional(PROVE, q)
            .map_err(|_| Code::Denied)?;
        let check = Check {
            who,
            instance: i,
            manifest: entry.source,
            declared: requested.clone(),
            ceiling: Rights::from([Scope::Overlay, Scope::Desktop, Scope::Geometry(None)]),
            requested,
            interactive: true,
        };
        if !current(self.root, self.view, entry, &check) {
            return Err(Code::Stale);
        }
        match self.access.policy.check(check.clone(), clock_get()) {
            Response::Allowed(_) => Ok(None),
            Response::Review(id) => {
                let (_, missing) = self.access.policy.pending(id).ok_or(Code::Stale)?;
                let explanation = explanations.join(" · ");
                let r = wire::Review {
                    token: wire::Token {
                        session: id.session,
                        number: id.number,
                    },
                    rights: access::mask(missing).map_err(|_| Code::Denied)?,
                    system: entry.location.origin == Origin::System,
                    code: who.code,
                    name: &entry.manifest.application.name,
                    id: &entry.manifest.application.id,
                    explanation: &explanation,
                };
                let p = Prompt::begin(self.view, r).map_err(|_| Code::Failed)?;
                p.watch(raw(&self.port), access::KEY | id.number)
                    .map_err(|_| Code::Failed)?;
                Ok(Some((check, id, p)))
            }
            Response::Busy | Response::Joined(_) => Err(Code::Busy),
            Response::Storage => Err(Code::Failed),
            _ => Err(Code::Denied),
        }
    }
    pub(super) fn optional(&mut self, i: Instance, q: Request, reply: OwnedHandle) {
        match self.begin_optional(i, q) {
            Err(code) => {
                if code == Code::Failed {
                    self.access.policy.retire(i)
                }
                answer(i, q, reply, code)
            }
            Ok(None) => {
                let code = self.apply(i, q);
                answer(i, q, reply, code)
            }
            Ok(Some((check, id, prompt))) => {
                self.access.optional = Some(Optional {
                    check,
                    id,
                    request: q,
                    reply,
                    prompt,
                    deadline: deadline_after(121_000_000_000),
                })
            }
        }
    }
    pub(super) fn cancel_optional(&mut self) {
        if let Some(p) = self.access.optional.take() {
            self.access.policy.retire(p.check.instance);
            answer(p.check.instance, p.request, p.reply, Code::Cancelled)
        }
    }
    pub(super) fn optional_ready(&mut self, key: u64) {
        if self
            .access
            .optional
            .as_ref()
            .is_none_or(|p| (access::KEY | p.id.number) != key)
        {
            return;
        }
        let Optional {
            check,
            id,
            request,
            reply,
            prompt,
            ..
        } = self.access.optional.take().unwrap();
        let i = check.instance;
        let choice = match prompt.finish() {
            Ok(wire::Choice::Once) => Choice::Once,
            Ok(wire::Choice::Remember) => Choice::Remember,
            Ok(wire::Choice::Deny) => Choice::Deny,
            _ => Choice::Cancel,
        };
        let result = if self
            .access
            .entries
            .get(&i)
            .is_some_and(|e| current(self.root, self.view, e, &check))
        {
            match self
                .access
                .policy
                .answer(id, &check, choice, clock_get(), |ledger| {
                    store::save(&self.access.dir, &self.registry, ledger).is_ok()
                }) {
                Response::Allowed(_) => self.apply(i, request),
                Response::Storage => {
                    self.narrow(None);
                    Code::Failed
                }
                Response::Denied => Code::Denied,
                _ => Code::Cancelled,
            }
        } else {
            self.access.policy.retire(i);
            Code::Stale
        };
        answer(i, request, reply, result)
    }
}
