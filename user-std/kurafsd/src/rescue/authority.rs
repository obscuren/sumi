//! One verified request on one recovery mount (Stages 7B–7D, D01/D02/D03/D19).
//!
//! A new mount starts disconnected. Only the private verifier may attest
//! that a current account supplied its password for the requested purpose.
//! The storage service binds that verdict to the immutable root from which
//! accountd read the record. A missing record leaves only public operations.
//! No field here holds a password, password hash, path or file contents.
//! A requester receives only the result of the operation. For a source
//! change, review and application are distinct requests. Only storage
//! can consume a verified application before dropping the mount.

use std::sync::Arc;

use sumi_abi::Stamp;
use sumi_kurafs::{Disk, Guid, Mode, Pool, RootId, read_install_record};
use sumi_kurafs_serve::export::Options;
use sumi_proto::kura::rescue::RewindView;
use sumi_proto::kura::{Op, Page, Request as KuraRequest};
use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};
use sumi_proto::storage::{Mounted, StorageReport};
use sumi_proto::{Status, dir, kind};
use sumi_ramfs::{Who, heap_room};
use sumi_rescue::Access;

use super::{Asker, RescueDisk, Served, denied};
use crate::open::At;
use crate::rewind_view;

/// One deadline covers both collecting proof and consuming it. Match the
/// 120-second limit for online approvals (K-I2), on the monotonic clock.
const TTL_NS: u64 = 120_000_000_000;

/// The console session and control connection are assigned by trusted
/// services. Check the entire kernel stamp again, including pid and app.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Client {
    pub session: u64,
    pub connection: u64,
    pub stamp: Stamp,
}

/// Fresh facts from read-only admission. A driver generation can start
/// at zero. On the fixed source, also compare the live device, installation
/// and full root identity. D17 does not detect every media change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Source {
    pub mount: u64,
    pub access: Access,
    pub device: Guid,
    pub media_generation: u64,
    pub pool: Guid,
    pub installation: Guid,
    pub install_generation: u64,
    pub root: RootId,
}

impl Source {
    fn valid(&self) -> bool {
        self.access.no_read().is_none()
            && self.mount != 0
            && self.device != [0; 16]
            && self.pool != [0; 16]
            && self.installation != [0; 16]
            && self.install_generation != 0
            && self.root.commit != 0
            && self.root.digest != [0; 32]
    }

    /// Both verification inputs and the eventual operation require an
    /// exact, provisioned read-only view. This checks the held filesystem.
    /// The caller also checks the generation bound to this connection.
    pub(super) fn matches_pool<D: Disk>(&self, pool: &Pool<D>) -> bool {
        self.valid()
            && pool.uuid() == self.pool
            && pool.recovery_head() == Some((self.device, self.root))
            && pool.install_record().is_some_and(|r| {
                r.install == self.installation
                    && r.generation == self.install_generation
                    && !r.fresh
                    && r.provisioned
                        .is_some_and(|boundary| boundary <= self.root.commit)
            })
    }
}

/// The current account must own this exact home volume at the pinned
/// root. A uid alone could identify a different home after a restore.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Owner {
    pub uid: u32,
    pub home: Guid,
}

/// Bind private work to a frozen server-side plan. The selection covers
/// every selected live path and object. The destination identity covers
/// the volume and device. The target covers the full output path. Never
/// use the short disk alias or the existing commit-only job id here.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Plan {
    pub selection: [u8; 32],
    pub destination: [u8; 32],
    pub media_generation: u64,
    pub target: [u8; 32],
    pub options: Options,
    pub attempt: Guid,
}

/// No raw read, general home, login or setup operation
/// is expressible. Selection and copy are different requests. Export still
/// needs independent destination, plan and private FAT32 consents.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Inspect {
        revision: u64,
    },
    ListRoots,
    Preview(RootId),
    /// Hash of one canonical Review or Apply request, excluding txid.
    /// The plan and the authority to acquire the writer stay in kurafsd.
    SourceChange([u8; 32]),
    /// Digest of the exact Select request and destination admission.
    /// Keep the name unresolved until a verified login is available.
    /// An unresolved request can never be consumed.
    Choose([u8; 32]),
    Select(Owner, [u8; 32]),
    Export(Owner, Plan),
}

/// An administrator verdict requires the current maintenance policy.
/// Personal operations require the owner's own password verdict and
/// a home binding checked by the storage service, even for an admin.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Principal {
    Administrator { uid: u32 },
    Account(Owner),
}

/// A fresh server operation number distinguishes consecutive identical
/// requests. It is local to the service and never supplied by a client.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Request {
    pub operation: u64,
    pub client: Client,
    pub source: Source,
    pub action: Action,
}

impl Request {
    /// Imports can contain existing uid values above the range for
    /// allocating new people. Use accountd's system-account rule.
    fn person(uid: u32) -> bool {
        !sumi_accounts::system_account(uid)
    }

    fn valid(&self) -> bool {
        let client = self.client;
        let stamp = client.stamp;
        let source = self.source;
        if self.operation == 0
            || client.session == 0
            || client.connection == 0
            || stamp.pid == 0
            || stamp.app == 0
            || stamp.uid != RESCUE_UID
            || stamp.gid != RESCUE_GID
            || stamp.ngroups != 0
            || stamp.groups.iter().any(|&g| g != 0)
            || !source.valid()
        {
            return false;
        }
        let known = |o: Owner| Self::person(o.uid) && o.home != [0; 16];
        match self.action {
            Action::Inspect { revision } => revision == 0 || revision == source.root.commit,
            Action::ListRoots => true,
            Action::Preview(target) => {
                (1..source.root.commit).contains(&target.commit) && target.digest != [0; 32]
            }
            Action::SourceChange(digest) => source.access == Access::Admitted && digest != [0; 32],
            Action::Choose(digest) => digest != [0; 32],
            Action::Select(owner, selection) => known(owner) && selection != [0; 32],
            Action::Export(owner, plan) => {
                known(owner)
                    && plan.selection != [0; 32]
                    && plan.destination != [0; 32]
                    && plan.target != [0; 32]
                    && plan.attempt != [0; 16]
            }
        }
    }

    fn permits(&self, principal: Principal) -> bool {
        match self.action {
            Action::Inspect { .. }
            | Action::ListRoots
            | Action::Preview(_)
            | Action::SourceChange(_) => {
                matches!(principal, Principal::Administrator { uid } if Self::person(uid))
            }
            Action::Select(owner, _) | Action::Export(owner, _) => {
                principal == Principal::Account(owner)
            }
            Action::Choose(_) => false,
        }
    }

    /// Account verification supplies the uid for the exact requested
    /// login. Resolve its volume only after that check so the response to
    /// BeginRead never reveals whether a login or home exists. Revalidate
    /// the fully bound operation before it reaches the approved state.
    pub(super) fn resolved(mut self, principal: Principal) -> Option<Self> {
        if let Action::Choose(digest) = self.action {
            let Principal::Account(owner) = principal else {
                return None;
            };
            self.action = Action::Select(owner, digest);
        }
        (self.valid() && self.permits(principal)).then_some(self)
    }
}

/// The handler keeps this correlation object with the private reply
/// endpoint. Allocation identity cannot recur while a delayed reply still
/// holds its reference, even across a remount or verifier restart.
pub(super) struct Challenge(Arc<()>);

enum State {
    Waiting(Arc<()>),
    Approved(Principal),
}

struct Pending {
    request: Request,
    deadline: u64,
    state: State,
}

/// One slot for the single recovery console. No map keyed by untrusted
/// names or connection ids. A new request cannot evict an active one.
/// A default slot has no verifier and can never accept a request.
#[derive(Default)]
pub(super) struct Authority {
    connected: bool,
    last_clock: u64,
    last_operation: u64,
    pending: Option<Pending>,
}

impl Authority {
    /// Create only for a newly established private verifier connection.
    pub fn connected() -> Self {
        Self {
            connected: true,
            ..Self::default()
        }
    }

    /// The serving loop takes the earliest of its own deadlines and this
    /// one. Even a late timer cannot extend a grant since every operation
    /// checks the clock independently.
    pub fn deadline(&self) -> Option<u64> {
        self.pending.as_ref().map(|p| p.deadline)
    }

    /// Drop any pending question or approval at its deadline or on clock
    /// regression. Keep the highest time seen so a backwards jump cannot
    /// open a new approval window.
    pub fn expire(&mut self, now: u64) {
        if now < self.last_clock || self.deadline().is_some_and(|end| now >= end) {
            self.pending = None;
        }
        self.last_clock = self.last_clock.max(now);
    }

    pub(super) fn next_operation(&self) -> Option<u64> {
        self.last_operation.checked_add(1)
    }

    /// Take the original question back from the slot. Neither a user
    /// operation number nor an echoed response can construct a challenge.
    /// A mismatch on this connection spends the question.
    pub(super) fn waiting(
        &mut self,
        now: u64,
        client: Client,
        action: Action,
    ) -> Option<(Request, Challenge)> {
        self.expire(now);
        let pending = self.pending.as_ref()?;
        if pending.request.client.connection != client.connection {
            return None;
        }
        if pending.request.client != client || pending.request.action != action {
            self.pending = None;
            return None;
        }
        let State::Waiting(id) = &pending.state else {
            return None;
        };
        Some((pending.request, Challenge(Arc::clone(id))))
    }

    /// Reserve the single verifier slot without displacing another caller.
    /// A fresh operation number prevents replay of an identical question.
    /// Only the private handler should retain the returned challenge.
    pub fn begin(&mut self, now: u64, request: Request) -> Option<Challenge> {
        self.expire(now);
        if !self.connected
            || now < self.last_clock
            || self.pending.is_some()
            || request.operation <= self.last_operation
            || !request.valid()
        {
            return None;
        }
        let deadline = now.checked_add(TTL_NS)?;
        let challenge = Challenge(Arc::new(()));
        self.last_operation = request.operation;
        self.pending = Some(Pending {
            request,
            deadline,
            state: State::Waiting(challenge.0.clone()),
        });
        Some(challenge)
    }

    /// Only the private reply callback may supply a verdict. A malformed
    /// reply or refusal spends its own challenge. A late callback cannot
    /// consume the current one. Never send this result back as a grant.
    pub fn verified(
        &mut self,
        now: u64,
        challenge: Challenge,
        verdict: Option<(Request, Principal)>,
    ) -> bool {
        self.expire(now);
        let Some(p) = &mut self.pending else {
            return false;
        };
        if !matches!(&p.state, State::Waiting(id) if Arc::ptr_eq(id, &challenge.0)) {
            return false;
        }
        if let Some((request, principal)) = verdict
            && request == p.request
            && let Some(bound) = request.resolved(principal)
        {
            p.request = bound;
            p.state = State::Approved(principal);
            return true;
        }
        self.pending = None;
        false
    }

    /// Call under the service lock with independently rechecked client,
    /// admission and authority facts. Missing evidence is a refusal.
    /// Spend before dispatch, including on mismatch or a failed operation.
    pub fn consume<T>(
        &mut self,
        now: u64,
        current: Request,
        principal: Option<Principal>,
        dispatch: impl FnOnce(Action) -> T,
    ) -> Option<T> {
        self.expire(now);
        let p = self.pending.take()?;
        let State::Approved(expected) = p.state else {
            return None;
        };
        (current == p.request && principal == Some(expected)).then(|| dispatch(p.request.action))
    }

    /// Revoke the named session, connection or operation only. Events
    /// left over from an older console cannot cancel a different one.
    pub fn session_ended(&mut self, session: u64) {
        self.pending
            .take_if(|p| p.request.client.session == session);
    }

    /// Revoke this connection's outstanding proof even if its verifier
    /// has already answered and dispatch is still pending.
    pub fn closed(&mut self, connection: u64) {
        self.pending
            .take_if(|p| p.request.client.connection == connection);
    }

    /// Match the exact operation so a delayed cancellation cannot
    /// spend a later request on the same connection.
    pub fn cancel(&mut self, request: Request) {
        self.pending.take_if(|p| p.request == request);
    }

    /// Permanent for this instance. Use on verifier loss, control
    /// teardown, changed authority, rescan, unmount or uncertain media.
    pub fn revoke(&mut self) {
        self.connected = false;
        self.pending = None;
    }
}

/// An answer for the private handler. Never return the engine's rewind
/// token, the principal or the request to a tree client.
pub(super) enum VerifiedRead {
    Report(Page),
    Rewind(RewindView),
}

impl<D: Disk + 'static> Served<RescueDisk<D>> {
    /// Spend the private verifier's result for a single read. The private
    /// handler must build `current` afresh under the service lock, checking
    /// the session and principal. Compare the generation recorded at
    /// admission and reopen the source to check its identity and root.
    /// The fixed boot device has no live media change counter.
    /// `conn` and `asker` come from the live service connection and kernel.
    pub(super) fn verified_read(
        &mut self,
        conn: u64,
        asker: Asker<'_>,
        current: Request,
        principal: Option<Principal>,
    ) -> Result<VerifiedRead, Status> {
        // Take the *stored* action and clear the slot even if validation
        // or the first allocation below fails. No client-supplied request
        // bytes are ever decoded with elevated permissions.
        let action = self
            .authority
            .consume(asker.clock, current, principal, std::convert::identity)
            .ok_or_else(denied)?;
        let c = self.conns.get(conn).ok_or_else(denied)?;
        let stamp = asker.stamp;
        if conn != current.client.connection
            || *stamp != current.client.stamp
            || !matches!(c.at, At::Tree(_))
            || c.kind != kind::DIR
            || c.access != dir::Access::ReadOnly
            || c.opener != Some((stamp.pid, stamp.app))
            || !matches!(
                action,
                Action::Inspect { .. } | Action::ListRoots | Action::Preview(_)
            )
        {
            return Err(denied());
        }
        heap_room()?;
        if c.who != Who::from_stamp(stamp) {
            return Err(denied());
        }

        // The proof, the mounted filesystem and the independent read of
        // the source must all agree. A held commit number can recur after
        // a rewind, so compare the canonical digest as well.
        let source = current.source;
        let pool = self.fs.pool();
        let access = match self.status().storage {
            StorageReport::Mounted(Mounted::Healthy | Mounted::Degraded) => Access::Admitted,
            StorageReport::Mounted(Mounted::ReadOnly) => Access::ReadOnly,
            _ => Access::Stopped,
        };
        let record = pool.install_record();
        if source.access != access
            || !self.mount.read_only
            || self.mount.uuid != source.pool
            || self.mount.commit != source.root.commit
            || !source.matches_pool(pool)
        {
            self.authority.revoke();
            return Err(denied());
        }

        // Format the same result that was checked. A second lookup by
        // commit number after these comparisons could name another root.
        match action {
            Action::Inspect { revision } => {
                // A report uses the held pool's in-memory findings, so
                // first check the currently readable head independently.
                if !Pool::open(&mut self.view, Mode::ReadOnly).is_ok_and(|fresh| {
                    source.matches_pool(&fresh) && fresh.install_record() == record
                }) {
                    self.authority.revoke();
                    return Err(denied());
                }
                let mut request = KuraRequest::new(Op::PoolStatus);
                request.revision = revision;
                let page = self.fs.inspect_read_only(
                    &mut self.checks,
                    conn,
                    stamp,
                    &request,
                    true,
                    asker.wall,
                    asker.clock,
                    self.random,
                )?;
                Ok(VerifiedRead::Report(page))
            }
            Action::ListRoots => {
                let Ok(list) = pool.rewind_targets_for_mount(&mut self.view) else {
                    self.authority.revoke();
                    return Err(denied());
                };
                if list.pool != source.pool
                    || list.head != source.root
                    || read_install_record(&mut self.view).ok() != record
                {
                    self.authority.revoke();
                    return Err(denied());
                }
                Ok(VerifiedRead::Rewind(rewind_view::list(&list)))
            }
            Action::Preview(target) => {
                let preview = pool
                    .preview_rewind_for_mount(&mut self.view, &target)
                    .map_err(|e| {
                        if !matches!(e, sumi_kurafs::RewindError::Ineligible(_)) {
                            self.authority.revoke();
                        }
                        denied()
                    })?;
                if preview.pool != source.pool
                    || preview.head != source.root
                    || preview.target != target
                    || preview.token.record() != record
                {
                    self.authority.revoke();
                    return Err(denied());
                }
                Ok(VerifiedRead::Rewind(rewind_view::preview_view(&preview)))
            }
            // A private file grant cannot be spent on a system read.
            Action::SourceChange(_)
            | Action::Choose(_)
            | Action::Select(..)
            | Action::Export(..) => Err(denied()),
        }
    }
}

#[cfg(test)]
mod tests;
