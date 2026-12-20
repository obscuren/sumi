//! Shared frozen versions (phase 10 stage 4, Task 5; KuraFS spec §7.3; R87, R88, R89): one
//! frozen memory object per version of a file, made at its first `GET_SNAPSHOT` (or
//! `GET_SLICE`) and shared by every start after it, paid for by `kurafsd` itself.
//!
//! - **Two quotas of its own** ([`VersionStore::new`], at start): `sys`'s versions are charged
//!   to one of [`SYS_VERSION_FRAMES`] and never let go (at most [`SYS_VERSIONS_MAX`]); every
//!   other volume's to one of [`SHARED_VERSION_FRAMES`] (at most [`SHARED_VERSIONS_MAX`], the
//!   least recently used let go). Which version and which budget is `Fs::version_of`'s rule;
//!   what is held is `Versions`' (`sumi-kurafs-serve`, host-tested).
//! - **What a program maps stays charged.** A version let go (a newer generation of its file,
//!   or the least recently used shared one) is only closed here: a program started from it
//!   keeps it alive through its own mapping, and its frames stay on `kurafsd`'s quota until
//!   that program ends. So a version that cannot be made for lack of the shared budget lets
//!   one more go and is tried once again; past that, and whenever `sys`'s is full, the asker
//!   is told `NO_SPACE`, and the wire falls back to today's copy on the asker's quota (R59):
//!   a start never fails for lack of `kurafsd`'s budget.
//! - **The bounds** (checked at compile time below): `kurafsd`'s frames cap (`frames:32768` in
//!   its configuration) holds the connections ([`CONN_FRAMES`]), the versions of two lives
//!   (a restart's predecessor's versions stay charged while programs map them: R88) and the
//!   pool's working set; the versions' handles fill at most half the handle table. The kernel
//!   memory of the version objects themselves is outside this bound.

use sumi_abi::HANDLE_TABLE_MAX;
use sumi_kurafs_serve::versions::{
    POOL_WORKING_FRAMES, SHARED_VERSION_FRAMES, SHARED_VERSIONS_MAX, SYS_VERSION_FRAMES,
    SYS_VERSIONS_MAX,
};

use crate::open::{CONN_COST_MAX, OPENS_PER_APP};

/// The frames the open connections may take: 64 apps at the full allowance (`open.rs`).
pub const CONN_FRAMES: u64 = (OPENS_PER_APP * CONN_COST_MAX * 64 / 4096) as u64;

// `kurafsd`'s frames cap holds the connections, two lives of versions and the pool (R88).
const _: () = assert!(
    CONN_FRAMES + 2 * (SYS_VERSION_FRAMES + SHARED_VERSION_FRAMES) + POOL_WORKING_FRAMES <= 32768
);
// The versions' handles fill at most half the handle table.
const _: () = assert!(SYS_VERSIONS_MAX + SHARED_VERSIONS_MAX <= HANDLE_TABLE_MAX / 2);

#[cfg(target_os = "sumi")]
pub use store::{VersionStore, fill, image_tag};

#[cfg(target_os = "sumi")]
mod store {
    use sumi_abi::VMO_FROZEN_RIGHTS;
    use sumi_kurafs::Disk;
    use sumi_kurafs_serve::versions::{Budget, Version, Versions};
    use sumi_kurafs_serve::{Fs, Node};
    use sumi_proto::file::READ_MAX;
    use sumi_proto::{NO_SPACE, Status, from_error};
    use sumi_ramfs::PAGE;
    use sumi_rt::{
        Error, Handle, freeze_image, handle_close, handle_duplicate, quota_create,
        vmo_create_charged, vmo_write,
    };

    use super::{SHARED_VERSION_FRAMES, SYS_VERSION_FRAMES};

    /// Only nodes in the sealed, served system match. A path from the
    /// requester, a saved version or a file in a volume named sys cannot.
    pub fn image_tag<D: Disk>(fs: &mut Fs<D>, node: Node) -> u64 {
        let Node::In { vol, .. } = node else { return 0 };
        if fs.served_system() != Some(vol) || fs.sealed(vol) != Ok(true) {
            return 0;
        }
        let Ok(root) = fs.system_root() else { return 0 };
        let who = sumi_ramfs::Who::new(0, 0, &[]);
        let Ok(bin) = fs.lookup(root, "bin", &who) else {
            return 0;
        };
        for (i, name) in sumi_abi::SYSTEM_IMAGES.iter().enumerate() {
            if *name != "appd" && fs.lookup(bin, name, &who) == Ok(node) {
                return i as u64 + 1;
            }
        }
        0
    }

    /// The versions `kurafsd` holds, their two quotas and the code authority that freezes
    /// them (module docs).
    pub struct VersionStore {
        code: Handle,
        /// `sys`'s quota and every other volume's, both on `kurafsd`'s own job.
        sys: Handle,
        shared: Handle,
        held: Versions<Handle>,
    }

    impl VersionStore {
        /// The store, with its two quotas made on `kurafsd`'s job (`SYS_VERSION_FRAMES` and
        /// `SHARED_VERSION_FRAMES`); it freezes with `code`, which stays the caller's too.
        pub fn new(code: Handle) -> Result<VersionStore, Status> {
            let sys = quota_create(SYS_VERSION_FRAMES).map_err(from_error)?;
            let shared = match quota_create(SHARED_VERSION_FRAMES) {
                Ok(q) => q,
                Err(e) => {
                    let _ = handle_close(sys);
                    return Err(from_error(e));
                }
            };
            Ok(VersionStore {
                code,
                sys,
                shared,
                held: Versions::new(),
            })
        }

        /// The version `v` of the file `node` (not empty), made and held at its first ask: a
        /// duplicate of its handle with [`VMO_FROZEN_RIGHTS`], the caller's to send or close.
        /// `NO_SPACE` when its budget has no room for it (module docs).
        pub fn get<D: Disk>(
            &mut self,
            fs: &mut Fs<D>,
            v: &Version,
            node: Node,
            utc: u64,
        ) -> Result<Handle, Status> {
            self.get_with(fs, v, node, VMO_FROZEN_RIGHTS, utc)
        }

        /// [`VersionStore::get`], the duplicate with `rights`.
        pub fn get_with<D: Disk>(
            &mut self,
            fs: &mut Fs<D>,
            v: &Version,
            node: Node,
            rights: u32,
            utc: u64,
        ) -> Result<Handle, Status> {
            if let Some(&held) = self.held.get(&v.key) {
                return handle_duplicate(held, rights).map_err(from_error);
            }
            if self.held.full(v.budget) {
                return Err(NO_SPACE);
            }
            let made = match self.make(fs, v, node, utc) {
                // What it lets go frees frames only if no program maps it: tried once more.
                Err(NO_SPACE) if v.budget == Budget::Shared => match self.held.evict_shared() {
                    Some(old) => {
                        let _ = handle_close(old);
                        self.make(fs, v, node, utc)
                    }
                    None => Err(NO_SPACE),
                },
                made => made,
            }?;
            let answer = handle_duplicate(made, rights).map_err(from_error);
            for old in self.held.insert(v, made) {
                let _ = handle_close(old);
            }
            answer
        }

        /// A new frozen object holding the file `node` (`v.size` bytes, then zeros to the
        /// page's end), charged to `v`'s budget: `NO_SPACE` if the quota or the job is short.
        fn make<D: Disk>(
            &mut self,
            fs: &mut Fs<D>,
            v: &Version,
            node: Node,
            utc: u64,
        ) -> Result<Handle, Status> {
            let quota = match v.budget {
                Budget::Sys => self.sys,
                Budget::Shared => self.shared,
            };
            let bytes = v.size.div_ceil(PAGE as u64) * PAGE as u64;
            let vmo = vmo_create_charged(quota, bytes).map_err(|e| match e {
                Error::NoMemory => NO_SPACE,
                e => from_error(e),
            })?;
            let frozen = fill(fs, node, vmo, v.size, utc).and_then(|()| {
                freeze_image(self.code, vmo, image_tag(fs, node)).map_err(from_error)
            });
            let _ = handle_close(vmo);
            frozen
        }
    }

    /// Writes the `size` bytes of the file `node` into `vmo` from its start, in pieces of at
    /// most `READ_MAX`; what lies after them stays the zeros the object was born with. A
    /// verification the reads complete is dated `utc`, validated wall time (zero: unknown).
    pub fn fill<D: Disk>(
        fs: &mut Fs<D>,
        node: Node,
        vmo: Handle,
        size: u64,
        utc: u64,
    ) -> Result<(), Status> {
        let mut at = 0;
        while at < size {
            let piece = fs.read_at_time(node, at, READ_MAX, utc)?;
            if piece.is_empty() {
                break;
            }
            vmo_write(vmo, at, &piece).map_err(from_error)?;
            at += piece.len() as u64;
        }
        Ok(())
    }
}
