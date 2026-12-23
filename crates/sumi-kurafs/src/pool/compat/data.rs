//! Stored system data for Stage 7D (D26 and D31).
//!
//! A manifest says what the trial understands. Only a read of the actual
//! service volumes can show whether this root has that format. The same
//! checks run independently on each side of a rewind. Only the private
//! account bytes and home bindings must be identical across roots. Other
//! valid service state may roll back as described in the preview.

use super::{Disk, Incompatibility, ObjKind, Pool, ROOT_OBJ, VolId};
use crate::{DirEntry, Guid, ObjId, VolumeInfo, VolumeKind};
use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use sumi_accounts::{Accounts, Zeroizing, files};

mod desktop;

/// Private, short-lived evidence. Never format, clone, serialize or send
/// this to the console. Compare the original bytes, not a reconstruction
/// that could lose comments, spelling, ordering or a final newline.
/// The four buffers are wiped on both success and failure.
#[derive(PartialEq, Eq)]
pub(crate) struct DataIdentity {
    account: [Zeroizing<Vec<u8>>; 4],
    homes: Vec<Home>,
}

/// A reused name, object number or UID alone cannot identify a home.
#[derive(PartialEq, Eq)]
struct Home {
    volume: VolId,
    uuid: Guid,
    uid: u32,
    gid: u32,
}

/// Expected ownership of a private record in the stored service schema.
/// Service records require both numeric IDs; other desktop scopes require
/// their recorded user, with no restriction on the file's group.
#[derive(Clone, Copy)]
struct PrivateOwnership {
    uid: u32,
    gid: Option<u32>,
}

impl PrivateOwnership {
    const SERVICE: Self = Self {
        uid: 0,
        gid: Some(0),
    };

    fn scoped(uid: u32) -> Self {
        if uid == Self::SERVICE.uid {
            // A desktop scope owned by the service identity keeps the
            // same group requirement as the service-owned store.
            Self::SERVICE
        } else {
            Self { uid, gid: None }
        }
    }
}

impl<D: Disk> Pool<D> {
    /// A trial changes no home binding. A new disk can legitimately lack
    /// homes until its first login. A bare, unprovisioned engine pool can
    /// also have no service data at all. Never infer this case from a
    /// missing account volume on an installed system.
    pub(in crate::pool) fn trial_data(&mut self) -> Result<(), Incompatibility> {
        self.stored_data(false)
            .map(|_| ())
            .ok_or(Incompatibility::Data)
    }

    /// Rewind requires a provisioned, settled account store and every
    /// expected home. No permission or credential leaves the engine.
    pub(in crate::pool) fn data_identity(&mut self) -> Result<DataIdentity, Incompatibility> {
        self.stored_data(true)
            .flatten()
            .ok_or(Incompatibility::Data)
    }

    /// Failure yields None. A successful trial check has no reason to
    /// retain a copy of the account files. Only a successful rewind
    /// check returns the private identity for cross-root comparison.
    fn stored_data(&mut self, rewind: bool) -> Option<Option<DataIdentity>> {
        let record = self.install_record()?;
        if record.fresh || !self.pending_homes().ok()?.is_empty() {
            return None;
        }
        let volumes = self.volumes().ok()?;
        let mut account = None;
        let mut names = BTreeSet::new();
        let mut uuids = BTreeSet::new();
        let mut services = 0;
        for v in &volumes {
            // An ambiguous sealed target is a reason to block Keep,
            // never a reason to trap the operator in a broken trial.
            let relevant = v.kind == VolumeKind::Service || (rewind && v.name.starts_with("home/"));
            if relevant && (!names.insert(&v.name) || v.uuid == [0; 16] || !uuids.insert(v.uuid)) {
                return None;
            }
            if v.kind != VolumeKind::Service {
                if v.name.starts_with("service/") || v.name == "desktop/state" {
                    return None;
                }
                continue;
            }
            services += 1;
            let root = self.stat(v.id, ROOT_OBJ).ok()?;
            if self.volume(&v.name).ok()?? != v.id
                || (root.kind, root.uid, root.gid, root.mode) != (ObjKind::Dir, 0, 0, 0o700)
            {
                return None;
            }
            match v.name.as_str() {
                "service/accountd" => account = Some(v.id),
                "service/appd" => self.desktop_store(v.id, false)?,
                "desktop/state" => self.desktop_store(v.id, true)?,
                // No support for guessing the schema of another service.
                _ => return None,
            }
        }
        if record.provisioned.is_none() {
            return (!rewind && services == 0).then_some(None);
        }
        let account = self.account_files(account?)?;
        let passwd = core::str::from_utf8(&account[0]).ok()?;
        let group = core::str::from_utf8(&account[1]).ok()?;
        let hashes = core::str::from_utf8(&account[2]).ok()?;
        files::parse_retired(core::str::from_utf8(&account[3]).ok()?).ok()?;
        if !files::recovery_memberships_fit(group) {
            return None;
        }
        let accounts = Accounts::load(passwd, group, hashes).ok()?;
        if accounts.users().is_empty()
            || accounts.groups().is_empty()
            || accounts
                .groups()
                .iter()
                .flat_map(|g| &g.members)
                .any(|name| accounts.user_by_name(name).is_none())
        {
            return None;
        }
        for u in accounts.users() {
            accounts.group_by_gid(u.gid)?;
            if let Some(phc) = accounts.hash_of(&u.name) {
                sumi_accounts::cost_of(phc)?;
            }
        }
        if !rewind {
            return Some(None);
        }
        // Before accountd can refresh the public copies, the normal
        // mount uses them to create homes and resolve alert recipients.
        // An absent copy supplies no binding. An existing, stale one
        // could silently bind a different person after rewind.
        if let Some(etc) = self.volume("etc").ok()? {
            for (name, expected) in [(b"passwd".as_slice(), &account[0]), (b"group", &account[1])] {
                if let Some(id) = self.lookup(etc, ROOT_OBJ, name).ok()? {
                    let st = self.stat(etc, id).ok()?;
                    if st.kind != ObjKind::File
                        || st.size != expected.len() as u64
                        || self.private_bytes(etc, id, st.size)?.as_slice() != expected.as_slice()
                    {
                        return None;
                    }
                }
            }
        }
        let homes = self.home_bindings(&accounts, &volumes)?;
        Some(Some(DataIdentity { account, homes }))
    }

    /// Validate every name at its actual lookup path as well as in the
    /// directory list. An extra staging file, a save marker, a missing
    /// field, a link or an unknown extension cannot prove a settled schema.
    /// Preflight the combined byte limit before allocating payloads.
    fn account_files(&mut self, vol: VolId) -> Option<[Zeroizing<Vec<u8>>; 4]> {
        let page = self.read_dir(vol, ROOT_OBJ, 0, 5).ok()?;
        if page.next.is_some()
            || self
                .lookup(vol, ROOT_OBJ, files::SAVE_MARKER.as_bytes())
                .ok()?
                .is_some()
        {
            return None;
        }
        let mut seen = BTreeSet::new();
        let mut remaining = files::RECORD_BYTES_MAX;
        let mut fields = [None; 4];
        let mut history = None;
        for e in page.entries {
            if !seen.insert(e.obj) {
                return None;
            }
            let size = self.private_file(vol, ROOT_OBJ, &e, PrivateOwnership::SERVICE)?;
            if e.name == b"last-login" {
                if history.is_some() || size > files::HISTORY_BYTES_MAX as u64 {
                    return None;
                }
                history = Some((e.obj, size));
                continue;
            }
            let slot = files::RECORD_FILES
                .iter()
                .position(|name| name.as_bytes() == e.name)?;
            let field = fields.get_mut(slot)?;
            if field.replace((e.obj, size)).is_some() {
                return None;
            }
            remaining = remaining.checked_sub(size)?;
        }
        if let Some((id, len)) = history {
            files::parse_login_history(&self.private_bytes(vol, id, len)?)?;
        }
        let mut out: [Zeroizing<Vec<u8>>; 4] = Default::default();
        for (slot, field) in out.iter_mut().zip(fields) {
            let (id, len) = field?;
            *slot = self.private_bytes(vol, id, len)?;
        }
        Some(out)
    }

    fn private_file(
        &mut self,
        vol: VolId,
        dir: ObjId,
        e: &DirEntry,
        ownership: PrivateOwnership,
    ) -> Option<u64> {
        let st = self.stat(vol, e.obj).ok()?;
        (e.kind == ObjKind::File
            && st.kind == ObjKind::File
            && st.uid == ownership.uid
            && ownership.gid.is_none_or(|gid| st.gid == gid)
            && st.mode == 0o600
            && st.nlink == 1
            && self.lookup(vol, dir, &e.name).ok()?? == e.obj)
            .then_some(st.size)
    }

    /// Caller bounds the size. Wipe a partial read too.
    fn private_bytes(&mut self, vol: VolId, id: ObjId, size: u64) -> Option<Zeroizing<Vec<u8>>> {
        let n = usize::try_from(size).ok()?;
        let mut bytes = Zeroizing::new(Vec::new());
        bytes.try_reserve_exact(n).ok()?;
        bytes.resize(n, 0);
        let mut at = 0;
        while at < n {
            let got = self.read(vol, id, at as u64, bytes.get_mut(at..)?).ok()?;
            if got == 0 {
                return None;
            }
            at += got;
        }
        Some(bytes)
    }

    /// Follow the same per-account mapping as homes_from. Require exactly
    /// one home per binding, with no pending removals or unbound extras.
    /// File contents can change. Identity and ownership cannot.
    fn home_bindings(&mut self, accounts: &Accounts, volumes: &[VolumeInfo]) -> Option<Vec<Home>> {
        let mut homes = Vec::new();
        for user in files::with_homes(accounts.users()) {
            if user.home.strip_prefix("/home/") != Some(user.name.as_str())
                || accounts
                    .users()
                    .iter()
                    .any(|u| u.uid != user.uid && u.home == user.home)
            {
                return None;
            }
            let name = user.home.strip_prefix('/')?;
            let vol = volumes.iter().find(|v| v.name == name)?;
            if vol.kind != VolumeKind::File || self.volume(name).ok()?? != vol.id {
                return None;
            }
            let st = self.stat(vol.id, ROOT_OBJ).ok()?;
            if (st.kind, st.uid, st.gid) != (ObjKind::Dir, user.uid, user.gid) {
                return None;
            }
            homes.push(Home {
                volume: vol.id,
                uuid: vol.uuid,
                uid: st.uid,
                gid: st.gid,
            });
        }
        let count = volumes
            .iter()
            .filter(|v| v.name.starts_with("home/"))
            .count();
        (count == homes.len()).then_some(homes)
    }
}
