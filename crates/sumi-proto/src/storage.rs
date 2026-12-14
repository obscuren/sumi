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
//! A name is a node name, 1 to [`NAME_MAX`] bytes of `[a-z0-9-]`, else [`BAD_MESSAGE`].

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, Status};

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
