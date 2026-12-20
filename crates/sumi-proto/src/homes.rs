//! The homes protocol (phase 7.6 spec §5.2, rulings 76-D10, 76-C8 I5 and I6), spoken with
//! `kurafsd` on `/admin/homes`, its admin node, which only `privd`'s view keeps (invariant
//! F1; `ramfsd` served it until phase 10 stage 3). Holding the node is the authority (N10):
//! `kurafsd` never asks who sent a request.
//!
//! - [`MakeHome`] `{ name, uid, gid, again }` makes `/home/NAME`, owned by `uid` and `gid`,
//!   mode `0700`, with the skeleton's files: `EXISTS` if the name is there, and also, unless
//!   `again`, if `uid` already owns any node anywhere in `kurafsd`'s file volumes (I6: a uid
//!   with files left from an earlier holder is never given to a new user; `again` is only for
//!   `privd`'s rollback of a removal, whose user may still own files in `/tmp`).
//! - [`RemoveHome`] `{ name, uid, recursive }` checks and removes in one step: `NOT_FOUND` if
//!   there is no such directory, `ACCESS_DENIED` if its owner is another uid, and without
//!   `recursive` `NOT_EMPTY` unless it holds only the skeleton's directories and files, each
//!   byte-equal to the skeleton (I5), with nothing changed. Persistent account removal also
//!   returns `HAS_HISTORY` while a saved point or its removal is outstanding, even recursively.
//!
//! Both are answered by a bare status header. A name is one path component of at most
//! [`NAME_MAX`] bytes (an account's name: no `/`), else [`BAD_MESSAGE`].
//!
//! Three bare requests are taken only on `accountd`'s own storage connection (the root of its
//! volume `service/accountd`, which `init` hands it as its start handle `storage`): holding
//! that connection is the authority (N10), and `kurafsd` answers them on no other connection.
//! - [`RECONCILE`]: finishes pending home removals (a bare status).
//! - [`INSTALL_STATE`] (KuraFS 6M-3): the pool's installation state, answered by
//!   [`InstallState`]: whether the installation is an explicitly initialized fresh one waiting
//!   for its first administrator, one with provisioning not yet marked complete, or one
//!   provisioned, and whether the pool is open for writing.
//! - [`PROVISION`] (KuraFS 6M-3): marks provisioning complete in the installation record,
//!   committing first what is outstanding (the completion evidence; for a fresh installation
//!   the same record change ends the fresh state), durable in both copies before the answer
//!   (a bare status: `OK` also when it was marked already).

use crate::accounts::NAME_LEN_MAX;
use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, Status, path};

/// [`MakeHome`] (a bare status).
pub const MAKE_HOME: u32 = 0x1000;
/// [`RemoveHome`] (a bare status).
pub const REMOVE_HOME: u32 = 0x1001;
/// Bare request on accountd's private storage root only.
pub const RECONCILE: u32 = 0x1002;
/// Bare request on accountd's private storage root only, answered by [`InstallState`]
/// (KuraFS 6M-3).
pub const INSTALL_STATE: u32 = 0x1003;
/// Bare request on accountd's private storage root only (a bare status; KuraFS 6M-3).
pub const PROVISION: u32 = 0x1004;

/// The longest name: an account's.
pub const NAME_MAX: usize = NAME_LEN_MAX;

/// [`BAD_MESSAGE`] unless `name` is one component (`path::check_name`) of at most
/// [`NAME_MAX`] bytes, with no control character.
fn home_name(name: &str) -> Result<(), Status> {
    let ok = name.len() <= NAME_MAX
        && path::check_name(name).is_ok()
        && !name.chars().any(char::is_control);
    if ok { Ok(()) } else { Err(BAD_MESSAGE) }
}

/// Makes `/home/NAME` (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MakeHome<'a> {
    pub name: &'a str,
    pub uid: u32,
    pub gid: u32,
    /// Made even if `uid` owns nodes already (`privd`'s rollback only).
    pub again: bool,
}

impl<'a> Body<'a> for MakeHome<'a> {
    const ORDINAL: u32 = MAKE_HOME;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        home_name(self.name)?;
        w.str8(self.name, NAME_MAX)?;
        w.u32(self.uid)?;
        w.u32(self.gid)?;
        w.bool(self.again)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let name = r.str8(NAME_MAX)?;
        let uid = r.u32()?;
        let gid = r.u32()?;
        let again = r.bool()?;
        home_name(name)?;
        Ok(MakeHome {
            name,
            uid,
            gid,
            again,
        })
    }
}

codec!(MakeHome<'a>);

/// Removes `/home/NAME` (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoveHome<'a> {
    pub name: &'a str,
    /// The owner it must have.
    pub uid: u32,
    /// The whole tree (`userdel -r`); else only a home that holds nothing but the skeleton.
    pub recursive: bool,
}

impl<'a> Body<'a> for RemoveHome<'a> {
    const ORDINAL: u32 = REMOVE_HOME;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        home_name(self.name)?;
        w.str8(self.name, NAME_MAX)?;
        w.u32(self.uid)?;
        w.bool(self.recursive)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let name = r.str8(NAME_MAX)?;
        let uid = r.u32()?;
        let recursive = r.bool()?;
        home_name(name)?;
        Ok(RemoveHome {
            name,
            uid,
            recursive,
        })
    }
}

codec!(RemoveHome<'a>);

/// The pool's installation state (KuraFS 6M-3), from its installation record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installation {
    /// An explicitly initialized fresh installation, waiting for its first administrator.
    Fresh,
    /// Not fresh, and provisioning is not marked complete: a pool made before 6M-3, or one
    /// whose making was cut before the mark.
    Unprovisioned,
    /// Provisioning is complete (the record holds its boundary).
    Provisioned,
}

impl Installation {
    fn byte(self) -> u8 {
        match self {
            Installation::Fresh => 1,
            Installation::Unprovisioned => 2,
            Installation::Provisioned => 3,
        }
    }

    fn from_byte(b: u8) -> Result<Self, Status> {
        match b {
            1 => Ok(Installation::Fresh),
            2 => Ok(Installation::Unprovisioned),
            3 => Ok(Installation::Provisioned),
            _ => Err(BAD_MESSAGE),
        }
    }
}

/// The answer to [`INSTALL_STATE`]: the installation state and whether the pool is open for
/// writing (a read-only pool cannot be provisioned).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstallState {
    pub installation: Installation,
    pub writable: bool,
}

impl InstallState {
    /// The whole reply's length.
    pub const LEN: usize = crate::HEADER_LEN + 2;
}

impl<'a> Body<'a> for InstallState {
    const ORDINAL: u32 = INSTALL_STATE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(self.installation.byte())?;
        w.bool(self.writable)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let installation = Installation::from_byte(r.u8()?)?;
        let writable = r.bool()?;
        Ok(InstallState {
            installation,
            writable,
        })
    }
}

codec!(InstallState);
