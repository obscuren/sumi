//! Stage 7D service compatibility for appd. Only the versioned service
//! envelopes belong to this check. appd remains the sole interpreter of
//! policy entries, grants and placements. The app-specific files inside
//! `state-<installation>` are opaque user data and are never opened here.

use super::{DirEntry, Disk, ObjId, ObjKind, Pool, PrivateOwnership, ROOT_OBJ, VolId};
use alloc::collections::BTreeSet;
use alloc::string::ToString;
use sumi_proto::window::placement::Placement;

/// Bound the work on a populated desktop independently of file sizes.
/// A refusal never returns a successful check of a prefix.
const ENTRIES: usize = 65_536;
const PAGE: usize = 64;

fn account(name: &[u8]) -> Option<u32> {
    let n: u32 = core::str::from_utf8(name).ok()?.parse().ok()?;
    (n.to_string().as_bytes() == name).then_some(n)
}

impl<D: Disk> Pool<D> {
    /// A desktop login receives the scoped leaf user-UID as its appd
    /// storage directory. A service launched with storage=own receives
    /// the root of service/appd instead. Both contain decimal UID folders.
    pub(super) fn desktop_store(&mut self, vol: VolId, scoped: bool) -> Option<()> {
        let mut budget = ENTRIES;
        self.walk_store(vol, ROOT_OBJ, &mut budget, |p, e, left| {
            if scoped {
                let uid = account(e.name.strip_prefix(b"user-")?)?;
                let st = p.stat(vol, e.obj).ok()?;
                if (st.kind, st.uid, st.gid, st.mode) != (ObjKind::Dir, uid, 0, 0o700) {
                    return None;
                }
                p.walk_store(vol, e.obj, left, |p, sub, left| {
                    if account(&sub.name)? != uid {
                        return None;
                    }
                    p.app_directory(vol, sub.obj, uid, PrivateOwnership::scoped(uid), left)
                })
            } else {
                p.app_directory(
                    vol,
                    e.obj,
                    account(&e.name)?,
                    PrivateOwnership::SERVICE,
                    left,
                )
            }
        })
    }

    fn app_directory(
        &mut self,
        vol: VolId,
        dir: ObjId,
        uid: u32,
        ownership: PrivateOwnership,
        left: &mut usize,
    ) -> Option<()> {
        let st = self.stat(vol, dir).ok()?;
        if st.kind != ObjKind::Dir || st.uid != ownership.uid {
            return None;
        }
        self.walk_store(vol, dir, left, |p, e, _| {
            if let Some(id) = e.name.strip_prefix(b"state-") {
                let st = p.stat(vol, e.obj).ok()?;
                return (id.len() == 64
                    && id
                        .iter()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    && (st.kind, st.uid, st.mode) == (ObjKind::Dir, ownership.uid, 0o700))
                    .then_some(());
            }
            // Bounds, tags and UID fields match appd's policy/store.rs,
            // choices.rs and checkpoint.rs. Refuse unknown versions,
            // unpublished staging files, short or unsealed records.
            // `handlers` is the table that `choices` replaced. An account
            // keeps it until appd first saves a choice.
            let (tag, limit): (&[u8], u64) = match e.name.as_slice() {
                b"policy" => (b"SABPOL\0\x01", 512 * 1024),
                b"handlers" => (b"SAH1", 40 + 64 * 64),
                b"choices" => (b"SAC1", 12 + 256 * (3 * 256 + 1) + 32),
                b"reopen" => (b"SUMIRE\0\x01", 8192),
                _ => return None,
            };
            let len = p.private_file(vol, dir, &e, ownership)?;
            if len > limit {
                return None;
            }
            let bytes = p.private_bytes(vol, e.obj, len)?;
            let (body, digest) = bytes.split_at(bytes.len().checked_sub(32)?);
            if blake3::hash(body).as_bytes() != digest {
                return None;
            }
            let payload = body.strip_prefix(tag)?.strip_prefix(&uid.to_le_bytes())?;
            match e.name.as_slice() {
                b"policy" => policy_layout(payload),
                b"handlers" => handler_layout(payload),
                b"choices" => choices_layout(payload),
                b"reopen" => reopen_layout(payload),
                _ => None,
            }
        })
    }

    /// Check the name index as well as the cookie walk. A different
    /// object at the path cannot stand in for the one that was checked.
    fn walk_store(
        &mut self,
        vol: VolId,
        dir: ObjId,
        budget: &mut usize,
        mut visit: impl FnMut(&mut Self, DirEntry, &mut usize) -> Option<()>,
    ) -> Option<()> {
        let mut start = 0;
        loop {
            let page = self.read_dir(vol, dir, start, PAGE).ok()?;
            for e in page.entries {
                *budget = budget.checked_sub(1)?;
                if self.lookup(vol, dir, &e.name).ok()?? != e.obj {
                    return None;
                }
                visit(self, e, budget)?;
            }
            match page.next {
                None => return Some(()),
                Some(next) if next > start => start = next,
                _ => return None,
            }
        }
    }
}

/// A string after its length in one byte, as appd stores it.
fn byte_string<'a>(records: &mut &'a [u8]) -> Option<&'a str> {
    let len = usize::from(*records.split_off_first()?);
    core::str::from_utf8(records.split_off(..len)?).ok()
}

/// Match sumi-bundle's Location::new. The name is a stored key and must
/// be unambiguous.
fn bundle_directory(name: &str) -> bool {
    name.strip_suffix(".app")
        .is_some_and(|stem| !stem.trim().is_empty() && !stem.starts_with('.'))
        && !name.contains(['/', '\\', '\u{feff}'])
        && name.chars().all(sumi_proto::window::title_char)
}

/// Match Registry::restore.
fn valid_bundle_id(id: &str) -> bool {
    id.len() <= 128
        && id.contains('.')
        && id.split('.').all(|token| {
            token.len() <= 63
                && token.starts_with(|c: char| c.is_ascii_lowercase())
                && token
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !token.ends_with('-')
        })
}

/// Check appd's complete v1 registry and each ledger row, without
/// deciding whether the grant applies to a running app. A valid checksum
/// cannot make a newer scope or an ambiguous grant safe to roll back.
fn policy_layout(mut records: &[u8]) -> Option<()> {
    // At most two catalogues of 256 bundles plus one staged entry.
    const INSTALLATIONS: u16 = 513;
    if records.split_off(..32)? == [0; 32] {
        return None;
    }
    let next = u64::from_le_bytes(records.split_off(..8)?.try_into().ok()?);
    let count = u16::from_le_bytes(records.split_off(..2)?.try_into().ok()?);
    if count > INSTALLATIONS || next < u64::from(count) {
        return None;
    }
    let mut locations = BTreeSet::new();
    let mut installations = BTreeSet::new();
    for _ in 0..count {
        let origin = *records.split_off_first()?;
        let directory = byte_string(&mut records)?;
        let id = byte_string(&mut records)?;
        let installation = records.split_off(..32)?;
        if origin > 1
            || !bundle_directory(directory)
            || !valid_bundle_id(id)
            || installation == [0; 32]
            || !locations.insert((origin, directory))
            || !installations.insert(installation)
        {
            return None;
        }
        records = records.get(2 * 32..)?; // code and manifest digests
    }
    let grants = u16::from_le_bytes(records.split_off(..2)?.try_into().ok()?);
    let (rows, remainder) = records.as_chunks::<4>();
    if grants > 3 * count || !remainder.is_empty() || rows.len() != usize::from(grants) {
        return None;
    }
    // Installation identities above are unique. Index and scope are
    // sufficient to detect a duplicate even if the decision differs.
    let mut seen = BTreeSet::new();
    for &[lo, hi, scope, decision] in rows {
        let index = u16::from_le_bytes([lo, hi]);
        if index >= count
            || !(1..=3).contains(&scope)
            || decision > 1
            || !seen.insert((index, scope))
        {
            return None;
        }
    }
    Some(())
}

/// Each row maps one content type digest to one installation digest.
fn handler_layout(payload: &[u8]) -> Option<()> {
    let (rows, remainder) = payload.as_chunks::<64>();
    if rows.len() > 64 || !remainder.is_empty() {
        return None;
    }
    let mut keys = BTreeSet::new();
    for row in rows {
        if !keys.insert(row.get(..32)?) {
            return None;
        }
    }
    Some(())
}

/// Match appd's choices::decode. The app for each type and the meaning
/// of each extension are only text here. appd compares them with the
/// installed apps on every use, so it reads any text and so must this.
fn choices_layout(mut records: &[u8]) -> Option<()> {
    // Types and extensions together.
    const ROWS: usize = 256;
    let types = u16::from_le_bytes(records.split_off(..2)?.try_into().ok()?);
    let extensions = u16::from_le_bytes(records.split_off(..2)?.try_into().ok()?);
    if usize::from(types) + usize::from(extensions) > ROWS {
        return None;
    }
    let mut keys = BTreeSet::new();
    for _ in 0..types {
        let (mime, _id) = (byte_string(&mut records)?, byte_string(&mut records)?);
        let origin = *records.split_off_first()?;
        if origin > 1 || !bundle_directory(byte_string(&mut records)?) || !keys.insert(mime) {
            return None;
        }
    }
    keys.clear();
    for _ in 0..extensions {
        let (extension, _mime) = (byte_string(&mut records)?, byte_string(&mut records)?);
        if !keys.insert(extension) {
            return None;
        }
    }
    records.is_empty().then_some(())
}

/// Match appd's checkpoint::decode and add. These are row-level schema
/// checks. Only the broker can authorize an actual launch.
fn reopen_layout(payload: &[u8]) -> Option<()> {
    let [enabled, count, 0, 0, rest @ ..] = payload else {
        return None;
    };
    let mut body = rest;
    let last = u64::from_le_bytes(body.split_off(..8)?.try_into().ok()?);
    if *enabled > 1 || *count > 32 || body.len() != 173 * usize::from(*count) {
        return None;
    }
    let mut roles = BTreeSet::new();
    let mut documents = BTreeSet::new();
    let mut attempts = BTreeSet::new();
    for _ in 0..*count {
        let installation = body.split_off(..32)?;
        let code = body.split_off(..32)?;
        let manifest = body.split_off(..32)?;
        let document = body.split_off(..32)?;
        let role = u64::from_le_bytes(body.split_off(..8)?.try_into().ok()?);
        let attempt = u64::from_le_bytes(body.split_off(..8)?.try_into().ok()?);
        // Checkpoint order is output, rectangle, flags. The shared
        // placement decoder expects rectangle, output, flags.
        let mut placement: [u8; 28] = body.split_off(..28)?.try_into().ok()?;
        placement.get_mut(..24)?.rotate_left(8);
        Placement::decode(&placement).ok()?;
        let failures = *body.split_off_first()?;
        if role == 0
            || installation == [0; 32]
            || code == [0; 32]
            || manifest == [0; 32]
            || attempt > last
            || failures > 2
            || (attempt == 0) != (failures == 0)
            || !roles.insert((installation, role))
            || (document != [0; 32] && !documents.insert(document))
            || (attempt != 0 && !attempts.insert(attempt))
        {
            return None;
        }
    }
    Some(())
}
