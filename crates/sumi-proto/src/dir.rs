//! The directory protocol (spec §10.4, §11): every connection to a node understands [`Open`]
//! and [`ReadDir`]; the namespace service's view connections add [`Derive`], [`Bind`],
//! [`Unbind`] and [`BindScope`], which are requests answered with a bare status header.
//!
//! Paths travel as given; the server checks them with [`path`](mod@crate::path) (a view root
//! allows a leading `/`, other nodes do not).

use alloc::vec::Vec;

use sumi_abi::{MAX_GROUPS, Stamp};

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, HEADER_LEN, NAME_MAX, PATH_MAX, Status, kind, path};

/// [`Open`].
pub const OPEN: u32 = 1;
/// [`ReadDir`] and its reply [`ReadDirReply`].
pub const READ_DIR: u32 = 2;
/// [`Derive`].
pub const DERIVE: u32 = 3;
/// [`Bind`].
pub const BIND: u32 = 4;
/// [`Unbind`].
pub const UNBIND: u32 = 5;
/// [`BindScope`].
pub const BIND_SCOPE: u32 = 6;
/// [`OnOpen`] (an event).
pub const ON_OPEN: u32 = 0x100;

/// [`Open`] flag: a node connection, which speaks only this protocol even if the node is a
/// file or a service.
pub const NODE: u32 = 1;
/// Every [`Open`] flag; any other bit is [`BAD_MESSAGE`].
const OPEN_FLAGS: u32 = NODE;

/// The most `keep` paths of a [`Derive`].
pub const MAX_KEEP: usize = 64;
/// The most `add` paths of a [`Derive`] (a message carries at most 16 handles: the server end,
/// the quota and the adds).
pub const MAX_ADD: usize = 14;
/// The most bytes of entries in one [`ReadDirReply`], each entry counting
/// [`ENTRY_OVERHEAD`] plus its name.
pub const READ_DIR_MAX: usize = 8192;
/// The bytes an entry takes besides its name (its kind and its name's length).
pub const ENTRY_OVERHEAD: usize = 2;

/// Opens `path` (relative to the node; `""` is the node itself) with `flags`, answering on a
/// new connection. Carries one handle: the **server end** of a channel the client made. No
/// reply on this connection: the new one's first message is [`OnOpen`]; the client may
/// pipeline requests behind it.
///
/// `on_behalf_of` is the client's stamp, set by the namespace service when it forwards an
/// open to a mount. A server trusts it only on its mount connection (any client can write it
/// anywhere else). On the wire a stamp holds its pid, its app (the one services count
/// allowances by), its uid and gid, and only its first `ngroups` groups (the rest read back
/// as 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open<'a> {
    /// [`NODE`] or 0.
    pub flags: u32,
    /// At most [`PATH_MAX`] bytes.
    pub path: &'a str,
    /// The client the namespace service forwards for.
    pub on_behalf_of: Option<Stamp>,
}

impl Open<'_> {
    /// The handles it carries: the new connection's server end.
    pub const HANDLES: usize = 1;

    /// The bytes its encoding takes: a buffer of this size always holds it (a host test pins
    /// it to what [`Open::encode`] writes). Size a send buffer with it rather than by hand.
    pub fn encoded_len(&self) -> usize {
        // The header, the flags, the stamp flag, the stamp (pid, app, uid, gid, the group
        // count and the groups) if there is one, and the path with its two-byte length.
        let stamp = self.on_behalf_of.as_ref().map_or(0, |s| {
            8 + 8 + 4 + 4 + 1 + 4 * (s.ngroups as usize).min(MAX_GROUPS)
        });
        HEADER_LEN + 4 + 1 + stamp + 2 + self.path.len()
    }
}

impl<'a> Body<'a> for Open<'a> {
    const ORDINAL: u32 = OPEN;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.flags & !OPEN_FLAGS != 0 {
            return Err(BAD_MESSAGE);
        }
        w.u32(self.flags)?;
        w.bool(self.on_behalf_of.is_some())?;
        if let Some(stamp) = &self.on_behalf_of {
            let groups = stamp
                .groups
                .get(..stamp.ngroups as usize)
                .ok_or(BAD_MESSAGE)?;
            w.u64(stamp.pid)?;
            w.u64(stamp.app)?;
            w.u32(stamp.uid)?;
            w.u32(stamp.gid)?;
            // At most MAX_GROUPS (16): fits.
            w.u8(groups.len() as u8)?;
            for &g in groups {
                w.u32(g)?;
            }
        }
        w.str16(self.path, PATH_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let flags = r.u32()?;
        if flags & !OPEN_FLAGS != 0 {
            return Err(BAD_MESSAGE);
        }
        let on_behalf_of = if r.bool()? {
            let (pid, app, uid, gid) = (r.u64()?, r.u64()?, r.u32()?, r.u32()?);
            let ngroups = usize::from(r.u8()?);
            if ngroups > MAX_GROUPS {
                return Err(BAD_MESSAGE);
            }
            let mut groups = [0u32; MAX_GROUPS];
            for g in &mut groups[..ngroups] {
                *g = r.u32()?;
            }
            Some(Stamp {
                pid,
                app,
                uid,
                gid,
                ngroups: ngroups as u32,
                groups,
            })
        } else {
            None
        };
        let path = r.str16(PATH_MAX)?;
        Ok(Open {
            flags,
            path,
            on_behalf_of,
        })
    }
}

codec!(Open<'a>);

/// The first message on a connection made by [`Open`] (an event, `txid` 0): the open's
/// `status` (carried in the header) and, on success, the node's `kind`. On failure the server
/// closes the connection after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnOpen {
    pub status: Status,
    /// A [`kind`] ([`kind::DIR`], [`kind::FILE`] or [`kind::SERVICE`]), or 0 on failure.
    pub kind: u32,
}

impl<'a> Body<'a> for OnOpen {
    const ORDINAL: u32 = ON_OPEN;

    fn status(&self) -> Status {
        self.status
    }

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_kind_or_none(self.kind)?;
        w.u32(self.kind)
    }

    fn read(header: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let kind = r.u32()?;
        check_kind_or_none(kind)?;
        Ok(OnOpen {
            status: header.status,
            kind,
        })
    }
}

codec!(OnOpen);

fn check_kind_or_none(k: u32) -> Result<(), Status> {
    if k == 0 || kind::valid(k) {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}

/// Lists a directory from `cursor` (0: the start). Answered by [`ReadDirReply`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadDir {
    pub cursor: u32,
}

impl<'a> Body<'a> for ReadDir {
    const ORDINAL: u32 = READ_DIR;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.cursor)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(ReadDir { cursor: r.u32()? })
    }
}

codec!(ReadDir);

/// One directory entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// A [`kind`], [`kind::REMOTE`] included.
    pub kind: u32,
    /// A valid name ([`path::check_name`]).
    pub name: &'a str,
}

/// The reply to [`ReadDir`]: entries (at most [`READ_DIR_MAX`] bytes of them) and the cursor
/// to continue from (0: that was the end).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadDirReply<'a> {
    pub next_cursor: u32,
    pub entries: Vec<Entry<'a>>,
}

impl<'a> Body<'a> for ReadDirReply<'a> {
    const ORDINAL: u32 = READ_DIR;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        let count = u16::try_from(self.entries.len()).map_err(|_| BAD_MESSAGE)?;
        let mut total = 0usize;
        for e in &self.entries {
            check_entry(e)?;
            total += ENTRY_OVERHEAD + e.name.len();
        }
        if total > READ_DIR_MAX {
            return Err(BAD_MESSAGE);
        }
        w.u32(self.next_cursor)?;
        w.u16(count)?;
        for e in &self.entries {
            // A valid kind is at most 4.
            w.u8(e.kind as u8)?;
            w.str8(e.name, NAME_MAX)?;
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let next_cursor = r.u32()?;
        let count = r.u16()?;
        let mut entries = Vec::new();
        let mut total = 0usize;
        // At most 65 535 steps, each consuming at least two bytes or failing.
        for _ in 0..count {
            let e = Entry {
                kind: u32::from(r.u8()?),
                name: r.str8(NAME_MAX)?,
            };
            check_entry(&e)?;
            total += ENTRY_OVERHEAD + e.name.len();
            if total > READ_DIR_MAX {
                return Err(BAD_MESSAGE);
            }
            entries.push(e);
        }
        Ok(ReadDirReply {
            next_cursor,
            entries,
        })
    }
}

codec!(ReadDirReply<'a>);

fn check_entry(e: &Entry<'_>) -> Result<(), Status> {
    if !kind::valid(e.kind) || path::check_name(e.name).is_err() {
        return Err(BAD_MESSAGE);
    }
    Ok(())
}

/// Makes a new view from the caller's (on a view root connection): `keep` paths linked live,
/// `add` paths mounted to the connections that come with it. Carries, in order: the new view's
/// **server end**, a **quota** (the deposit is taken from it), and one node connection per
/// `add` path ([`Derive::handles`]). At most [`MAX_KEEP`] keep and [`MAX_ADD`] add paths.
/// Answered by a bare status header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Derive<'a> {
    pub keep: Vec<&'a str>,
    pub add: Vec<&'a str>,
}

impl Derive<'_> {
    /// The handles it carries: the server end, the quota and one per `add` path.
    pub fn handles(&self) -> usize {
        2 + self.add.len()
    }
}

impl<'a> Body<'a> for Derive<'a> {
    const ORDINAL: u32 = DERIVE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.keep.len() > MAX_KEEP || self.add.len() > MAX_ADD {
            return Err(BAD_MESSAGE);
        }
        // Both at most 64: they fit.
        w.u8(self.keep.len() as u8)?;
        w.u8(self.add.len() as u8)?;
        for p in self.keep.iter().chain(&self.add) {
            w.str16(p, PATH_MAX)?;
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let (keeps, adds) = (usize::from(r.u8()?), usize::from(r.u8()?));
        if keeps > MAX_KEEP || adds > MAX_ADD {
            return Err(BAD_MESSAGE);
        }
        let mut keep = Vec::new();
        for _ in 0..keeps {
            keep.push(r.str16(PATH_MAX)?);
        }
        let mut add = Vec::new();
        for _ in 0..adds {
            add.push(r.str16(PATH_MAX)?);
        }
        Ok(Derive { keep, add })
    }
}

codec!(Derive<'a>);

/// Generates a message holding one path, at most [`PATH_MAX`] bytes.
macro_rules! path_message {
    ($(#[$doc:meta])* $ty:ident, $field:ident, $ordinal:expr, $handles:expr) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $ty<'a> {
            pub $field: &'a str,
        }

        impl $ty<'_> {
            /// The handles it carries.
            pub const HANDLES: usize = $handles;
        }

        impl<'a> Body<'a> for $ty<'a> {
            const ORDINAL: u32 = $ordinal;

            fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
                w.str16(self.$field, PATH_MAX)
            }

            fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
                Ok($ty {
                    $field: r.str16(PATH_MAX)?,
                })
            }
        }

        codec!($ty<'a>);
    };
}

path_message!(
    /// Mounts the node connection it carries (one handle) at `path` in the view, on a
    /// connection with a bind scope covering it. Answered by a bare status header.
    Bind, path, BIND, 1
);

path_message!(
    /// Closes the mount at `path`, leaving its node dead, on a connection with a bind scope
    /// covering it. Carries no handle; answered by a bare status header.
    Unbind, path, UNBIND, 0
);

path_message!(
    /// Makes a new connection to the same view with the narrower bind scope `scope`. Carries
    /// one handle: the new connection's **server end** (it gets no [`OnOpen`]; it is live once
    /// the reply says ok). Answered by a bare status header.
    BindScope, scope, BIND_SCOPE, 1
);
