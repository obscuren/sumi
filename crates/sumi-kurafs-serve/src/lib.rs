//! The files tree `kurafsd` serves over a Kura pool (phase 10 stage 3, KuraFS spec §5): what
//! does not touch a system call, so it is host-tested as `sumi-ramfs` is for `ramfsd`.
//! `kurafsd` holds the wire, the block adapter, the clock and the timer.
//!
//! - **Nodes** ([`Node`]): `/home` itself ([`Node::Homes`]), or an object of a volume
//!   ([`Node::In`]). A volume's root is its object [`ROOT_OBJ`]; [`Fs::volume_root`] names it.
//! - **`/home` is a listing, not a volume** (plan Part B): it lists the volumes named
//!   `home/NAME` (one component) in name order, and opening `/home/NAME` enters that volume's
//!   root. It is `0/0/0o755` to the rule below. Nothing makes, removes, renames or changes
//!   anything in `/home` itself (`ACCESS_DENIED` for everyone, `CROSS_DEVICE` for a rename):
//!   only `MAKE_HOME` and `REMOVE_HOME` change it.
//! - **The rule** (invariant F1, word for word): [`sumi_ramfs::check_mode`], the one function
//!   `sumi-ramfs` uses too, on the object's owner, group and mode. Root is not special: no uid
//!   is compared with 0. Walking needs search on each directory walked through; making,
//!   removing or renaming a name needs write and search on its directory, and in a sticky one
//!   only the name's owner or the directory's owner removes or renames it; only an object's
//!   owner sets its mode. The order of the checks, and so the status a refusal answers, is
//!   `sumi_ramfs::Fs`'s (`tests/f1.rs` carries its tests).
//! - **Renames** are [`Pool::rename`] within one volume. When the two names fall in different
//!   volumes, or one of them is in `/home` itself, the answer is `CROSS_DEVICE` and nothing
//!   changes.
//! - **Stat ids** ([`Stat`]) are stable across restarts and reboots: `file_id` is the object
//!   id, `service_id` the pool UUID's first 8 bytes (little-endian) XOR (volume id << 32)
//!   (`/home` itself: volume 0, object [`ROOT_OBJ`]).
//! - **Statuses** ([`status()`]): every library [`Error`](sumi_kurafs::Error) becomes a status,
//!   and nothing read from a disk panics (K8).
//! - **Homes and storage** (`homes.rs`): a home is the `File` volume `home/NAME`
//!   ([`Fs::make_home`], [`Fs::remove_home`] with 7.6's rules, [`Fs::homes_from`] at start); a
//!   service's storage is the `Service` volume `service/NAME` ([`Fs::open_storage`]).
//! - **The certificate folders** (`certs.rs`, phase 12 part B): `/etc/certs` and the two in it,
//!   made at a start where they are missing ([`Fs::certificate_folders`]).
//! - **The installation state** (`install.rs`, KuraFS 6M-3): what `accountd` asks before it
//!   serves ([`Fs::install_state`]) and the completion evidence it asks for once its record is
//!   durable ([`Fs::provision`]).
//! - **The commit policy** (`policy.rs`): when `kurafsd` commits ([`Fs::commit_due`],
//!   [`COMMIT_INTERVAL_NS`], [`BATCH_OPS`], [`DIRTY_COMMIT_BLOCKS`], [`Fs::sync`]), and
//!   [`Fs::with_room`], which every changing call goes through: on `NO_SPACE` it commits once
//!   and calls again (items 55 and 58).
//! - **Export** ([`export`], KuraFS 6K-4): the engine that copies selected files to an export
//!   disk (FAT32 through `sumi-fat`), verifies each copy and publishes it under a completion
//!   record (invariant K-E2).
//! - **Frozen versions** ([`versions`]): which `GET_SLICE` and `GET_SNAPSHOT` requests get a
//!   version of a file ([`Fs::version_of`]), from which budget, and the cache that keeps one
//!   handle per version ([`Versions`]; R88, R89).
#![no_std]
#![cfg_attr(not(test), deny(clippy::indexing_slicing))]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod certs;
pub mod export;
pub mod health;
mod homes;
mod install;
mod management;
mod policy;
mod status;
mod tree;
pub use management::{Approval, Checks, Clocks};
pub mod versions;

#[cfg(test)]
mod tests;

pub use homes::{STORAGE_PREFIX, SkelEntry, skel_dirs, skeleton};
pub use install::Completed;
pub use policy::{BATCH_OPS, COMMIT_INTERVAL_NS, DIRTY_COMMIT_BLOCKS, Mono};
pub use status::status;
pub use sumi_kurafs::{Pool, ROOT_OBJ};
pub use tree::{
    Entry, FileVersion, Fs, HOME_PREFIX, HistoryPin, LiveCopy, Node, Opened, RecoveryScope,
    RestorePlan, SYS_VOLUME, Stat, point_name,
};
pub use versions::{Ask, Budget, Version, VersionKey, Versions};
