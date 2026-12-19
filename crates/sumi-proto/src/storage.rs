//! The storage protocol (phase 10 stage 3, Task 11; KuraFS spec §10.1), spoken by `init` with
//! `kurafsd` on its storage node, `/admin/kurafs-storage` (`sumi_config::STORAGE_NODE`), which
//! only `init`'s view keeps (`sumi-config` refuses any node whose view would). Holding the node
//! is the authority (N10): `kurafsd` never asks who sent a request.
//!
//! - [`OpenStorage`] `{ name }` carries one handle, the server end of a new node connection.
//!   `kurafsd` makes the `Service` volume `service/NAME` (`0/0/0o700`) if it is missing and
//!   serves that end as a node connection on the volume's root, whose opens' `on_behalf_of` it
//!   trusts: `init` adds the client end to the service's view at `/var/private/NAME` (Derive's
//!   `add`), so `nsd` holds it, as for any published node. It is answered by a bare status.
//!
//! - [`StartupState`] (6J-4a) asks how `kurafsd`'s start ended: [`StorageReport`] (`report.rs`).
//!
//! A name is a node name, 1 to [`NAME_MAX`] bytes of `[a-z0-9-]`, else [`BAD_MESSAGE`].
//!
//! - [`latch`] (KuraFS 6L-2b) is no message: the bytes of the boot latch, a memory object
//!   `init` keeps for the whole boot and lends each normal start of `kurafsd`, in which its
//!   first start records the system it serves, so a restart serves the same one.

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, Status};

pub mod latch;
mod report;
pub use report::{
    Mounted, NoPoolClass, REPORT_LEN, STARTUP_STATE, StartupState, StopCause, StorageReport,
};

/// [`OpenStorage`] (a bare status).
pub const OPEN_STORAGE: u32 = 0x1100;

/// The longest name: a node's (`sumi_config::NAME_LEN_MAX`).
pub const NAME_MAX: usize = 32;

/// [`BAD_MESSAGE`] unless `name` is 1 to [`NAME_MAX`] bytes of `[a-z0-9-]`.
fn storage_name(name: &str) -> Result<(), Status> {
    let ok = (1..=NAME_MAX).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { Err(BAD_MESSAGE) }
}

/// Opens the storage of the service `name` (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenStorage<'a> {
    pub name: &'a str,
}

impl OpenStorage<'_> {
    /// The handles it carries: the server end of the new node connection.
    pub const HANDLES: usize = 1;
}

impl<'a> Body<'a> for OpenStorage<'a> {
    const ORDINAL: u32 = OPEN_STORAGE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        storage_name(self.name)?;
        w.str8(self.name, NAME_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let name = r.str8(NAME_MAX)?;
        storage_name(name)?;
        Ok(OpenStorage { name })
    }
}

codec!(OpenStorage<'a>);

/// A named service with a persistent byte cap, including metadata stripes.
pub const OPEN_LIMITED: u32 = 0x1102;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpenLimited<'a> {
    pub name: &'a str,
    pub limit: u64,
}
impl<'a> Body<'a> for OpenLimited<'a> {
    const ORDINAL: u32 = OPEN_LIMITED;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        storage_name(self.name)?;
        if self.limit < 8192 {
            return Err(BAD_MESSAGE);
        }
        w.str8(self.name, NAME_MAX)?;
        w.u64(self.limit)
    }
    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let name = r.str8(NAME_MAX)?;
        storage_name(name)?;
        let limit = r.u64()?;
        if limit < 8192 {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { name, limit })
    }
}
codec!(OpenLimited<'a>);

#[cfg(test)]
#[test]
fn cap_never_decodes_as_an_unlimited_request() {
    let mut b = [0; 96];
    let x = OpenLimited {
        name: "accountd",
        limit: 1 << 32,
    };
    let n = x.encode(&mut b).unwrap();
    assert_eq!(OpenLimited::decode(&b[..n]), Ok(x));
    assert!(OpenStorage::decode(&b[..n]).is_err());
    assert!(OpenLimited::decode(&b[..n - 1]).is_err());
    assert!(OpenLimited { limit: 8191, ..x }.encode(&mut b).is_err());
    b[n - 8..n].fill(0);
    assert!(OpenLimited::decode(&b[..n]).is_err());
}

/// Only init's storage connection accepts this request. A successful
/// reply binds the supplied server end to one user's desktop state.
/// No path or other service name can be supplied.
pub const OPEN_DESKTOP: u32 = 0x1101;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpenDesktop {
    pub uid: u32,
}
impl<'a> Body<'a> for OpenDesktop {
    const ORDINAL: u32 = OPEN_DESKTOP;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.uid)
    }
    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Self { uid: r.u32()? })
    }
}
codec!(OpenDesktop);
#[cfg(test)]
#[test]
fn desktop_storage_is_not_a_named_service() {
    let d = OpenDesktop { uid: 1001 };
    let mut b = [0; 64];
    let n = d.encode(&mut b).unwrap();
    assert_eq!(OpenDesktop::decode(&b[..n]), Ok(d));
    assert!(OpenStorage::decode(&b[..n]).is_err());
    assert!(OpenDesktop::decode(&b[..n - 1]).is_err());
    assert!(OpenDesktop::decode(&b[..n + 1]).is_err());
}
