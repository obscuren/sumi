//! Opaque public names. These are comparison keys, never authority.
use crate::{ObjId, SnapshotId, Stat};

pub fn history_cookie(point: SnapshotId, dir: ObjId, cookie: u64) -> u64 {
    let mut h = blake3::Hasher::new();
    h.update(b"sumi.history.page.1");
    h.update(&point.guid);
    h.update(&dir.0.to_le_bytes());
    h.update(&cookie.to_le_bytes());
    let mut b = [0; 8];
    b.copy_from_slice(&h.finalize().as_bytes()[..8]);
    u64::from_le_bytes(b).max(1)
}
pub fn version_cursor(
    point: SnapshotId,
    dir: ObjId,
    revision: u64,
    uid: u32,
    name: &str,
    live: Option<[u8; 16]>,
) -> u64 {
    let mut h = blake3::Hasher::new();
    h.update(b"sumi.history.versions.page.1");
    h.update(&history_cookie(point, dir, revision).to_le_bytes());
    h.update(&uid.to_le_bytes());
    h.update(&[u8::from(live.is_some())]);
    h.update(&live.unwrap_or_default());
    h.update(name.as_bytes());
    let mut b = [0; 8];
    b.copy_from_slice(&h.finalize().as_bytes()[..8]);
    u64::from_le_bytes(b).max(1)
}
pub fn version_identity(volume: [u8; 16], obj: ObjId, s: Stat) -> [u8; 16] {
    let mut h = blake3::Hasher::new();
    h.update(b"sumi.history.version.1");
    h.update(&volume);
    for n in [
        obj.0,
        s.kind as u64,
        s.size,
        s.data_gen,
        s.mtime_ns,
        s.ctime_ns,
        s.btime_ns,
        u64::from(s.mode),
        u64::from(s.uid),
        u64::from(s.gid),
        u64::from(s.nlink),
    ] {
        h.update(&n.to_le_bytes());
    }
    let mut b = [0; 16];
    b.copy_from_slice(&h.finalize().as_bytes()[..16]);
    b
}
