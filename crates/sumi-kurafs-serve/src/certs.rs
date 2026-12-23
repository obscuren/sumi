//! The certificate folders (phase 12 part B): `/etc/certs`, with `trusted` and `blocked` in it,
//! where the admin adds and blocks the authorities that programs trust.
//!
//! - **`kurafsd` makes the missing ones at each start that can write**, root's and 0755, so
//!   disks from before phase 12 get them too. *Why:* a program that finds one missing refuses
//!   every secure connection, because it cannot tell "no such folder" from "not in my view".
//! - **On a pool too full for them each start tries again.** Each try commits, and can drop the
//!   oldest automatic history point to make room ([`Fs::with_room`]), also when that is not enough.
//! - **Nothing that is there is changed**, whatever it is: a folder keeps its owner and mode, and
//!   a file of that name stays. What is in the folders decides who is trusted, and only an admin
//!   decides that.

use sumi_kurafs::{Disk, Mode, ObjId, ObjKind, Owner, ROOT_OBJ, VolId};
use sumi_proto::{NOT_FOUND, Status};

use crate::{Fs, status};

/// The folders' owner and mode: everyone reads them, root changes them.
const FOLDER: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};

impl<D: Disk> Fs<D> {
    /// Makes `certs`, `certs/trusted` and `certs/blocked` in the `etc` volume where they are
    /// missing (module header), each through [`Fs::with_room`]: how many it made. None on a
    /// read-only pool. When none is missing it counts no change, so it causes no commit.
    /// `NOT_FOUND` for a pool without an `etc` volume. After an error, those made before it
    /// stay, and the next call makes the rest.
    pub fn certificate_folders(&mut self, now: u64) -> Result<usize, Status> {
        if self.pool.mode() == Mode::ReadOnly {
            return Ok(0);
        }
        let etc = self.pool.volume("etc").map_err(status)?.ok_or(NOT_FOUND)?;
        let (certs, mut made) = self.folder(etc, ROOT_OBJ, b"certs", now)?;
        if self.pool.stat(etc, certs).map_err(status)?.kind != ObjKind::Dir {
            return Ok(made);
        }
        for name in [b"trusted", b"blocked"] {
            made += self.folder(etc, certs, name, now)?.1;
        }
        Ok(made)
    }

    /// What `name` in the directory `dir` is, made as a [`FOLDER`] if nothing is there, and how
    /// many that made: 0 or 1.
    fn folder(
        &mut self,
        vol: VolId,
        dir: ObjId,
        name: &[u8],
        now: u64,
    ) -> Result<(ObjId, usize), Status> {
        if let Some(there) = self.pool.lookup(vol, dir, name).map_err(status)? {
            return Ok((there, 0));
        }
        let made = self.with_room(now, |fs| {
            fs.pool
                .create(vol, dir, name, ObjKind::Dir, FOLDER, now)
                .map_err(status)
        })?;
        Ok((made, 1))
    }
}
