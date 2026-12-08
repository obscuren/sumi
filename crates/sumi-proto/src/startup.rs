//! The start-up message (consoles spec §11.2): a program's arguments (its own name first), its
//! environment and its working directory, which its spawner passes in the bootstrap message
//! after the handle names (see `sumi_abi::SYS_SPAWN`). The kernel carries the bytes unread;
//! the program decodes them at start ([`split_bootstrap`], then [`Startup::decode`]).
//!
//! Encoding, little-endian, nothing after it:
//!
//! ```text
//! b"SU", version u8 = 1, argc u16, envc u16,
//! argc × (u16 len, bytes),
//! envc × (u16 key_len, key, u16 value_len, value),
//! u16 cwd_len, cwd
//! ```
//!
//! Arguments and values are any bytes. A key is not empty and holds no `=` and no NUL. The
//! working directory is absolute and follows [`path`]'s rules (it is a path in the process's
//! own namespace). At most [`STARTUP_COUNT_MAX`] arguments and as many variables. No bytes at
//! all are the empty start-up ([`Startup::empty`]): what a program started without one (by
//! `init`, a test, a `no_std` spawner) sees.

use alloc::vec::Vec;

use crate::header::{Reader, Writer};
use crate::{BAD_MESSAGE, Status, path};

/// The first bytes of a start-up message.
const MAGIC: &[u8; 2] = b"SU";
/// The version this module writes and reads.
const VERSION: u8 = 1;
/// The most arguments, and the most variables, a start-up message holds.
pub const STARTUP_COUNT_MAX: usize = 4096;

/// A program's arguments, environment and working directory, borrowed from the bytes they
/// were decoded from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Startup<'a> {
    /// The program's own name first (by convention: nothing checks it).
    pub args: Vec<&'a [u8]>,
    /// `(key, value)` pairs, in order.
    pub env: Vec<(&'a [u8], &'a [u8])>,
    /// An absolute path.
    pub cwd: &'a [u8],
}

impl Startup<'static> {
    /// No arguments, no environment, working directory `/`: what no start-up bytes mean.
    pub fn empty() -> Startup<'static> {
        Startup {
            args: Vec::new(),
            env: Vec::new(),
            cwd: b"/",
        }
    }
}

impl<'a> Startup<'a> {
    /// The bytes its encoding takes (a host test pins it to what [`Startup::encode`] writes).
    pub fn encoded_len(&self) -> usize {
        let args: usize = self.args.iter().map(|a| 2 + a.len()).sum();
        let env: usize = self.env.iter().map(|(k, v)| 4 + k.len() + v.len()).sum();
        MAGIC.len() + 1 + 2 + 2 + args + env + 2 + self.cwd.len()
    }

    /// Writes the message to `out`; returns its length. `BAD_MESSAGE` for what
    /// [`Startup::decode`] would refuse (too many arguments or variables, a bad key or working
    /// directory) or a field longer than 65 535 bytes; `Error::Invalid`'s status if `out` is
    /// too small (nothing is written past it).
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Status> {
        if self.args.len() > STARTUP_COUNT_MAX || self.env.len() > STARTUP_COUNT_MAX {
            return Err(BAD_MESSAGE);
        }
        if !self.env.iter().all(|(k, _)| key_ok(k)) || !cwd_ok(self.cwd) {
            return Err(BAD_MESSAGE);
        }
        let mut w = Writer::new(out);
        w.bytes(MAGIC)?;
        w.u8(VERSION)?;
        // At most STARTUP_COUNT_MAX (4096): both fit.
        w.u16(self.args.len() as u16)?;
        w.u16(self.env.len() as u16)?;
        for arg in &self.args {
            field(&mut w, arg)?;
        }
        for (key, value) in &self.env {
            field(&mut w, key)?;
            field(&mut w, value)?;
        }
        field(&mut w, self.cwd)?;
        Ok(w.len())
    }

    /// The start-up message in `bytes`: the empty start-up for no bytes, otherwise exactly one
    /// encoding. `BAD_MESSAGE` for anything else: another magic or version, a count past
    /// [`STARTUP_COUNT_MAX`], a bad key or working directory, bytes missing or left over. Never
    /// panics; each loop runs at most [`STARTUP_COUNT_MAX`] times and consumes input on each
    /// step.
    pub fn decode(bytes: &'a [u8]) -> Result<Startup<'a>, Status> {
        if bytes.is_empty() {
            return Ok(Startup::empty());
        }
        let mut r = Reader::new(bytes);
        if r.take(MAGIC.len())? != MAGIC || r.u8()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let argc = usize::from(r.u16()?);
        let envc = usize::from(r.u16()?);
        if argc > STARTUP_COUNT_MAX || envc > STARTUP_COUNT_MAX {
            return Err(BAD_MESSAGE);
        }
        // Every argument takes at least 2 bytes and every variable 4: never reserve more than
        // the bytes could hold.
        let mut args = Vec::with_capacity(argc.min(bytes.len() / 2));
        for _ in 0..argc {
            args.push(read_field(&mut r)?);
        }
        let mut env = Vec::with_capacity(envc.min(bytes.len() / 4));
        for _ in 0..envc {
            let key = read_field(&mut r)?;
            if !key_ok(key) {
                return Err(BAD_MESSAGE);
            }
            env.push((key, read_field(&mut r)?));
        }
        let cwd = read_field(&mut r)?;
        if !cwd_ok(cwd) {
            return Err(BAD_MESSAGE);
        }
        r.end()?;
        Ok(Startup { args, env, cwd })
    }
}

/// Splits a bootstrap message's bytes into the handle names (`nhandles` names, each with its
/// NUL) and the start-up bytes after them. If there are fewer than `nhandles` NULs (never in a
/// message the kernel made: it checks the names), all of it is names and the start-up bytes
/// are empty.
pub fn split_bootstrap(bytes: &[u8], nhandles: usize) -> (&[u8], &[u8]) {
    if nhandles == 0 {
        return (&[], bytes);
    }
    let end = bytes
        .iter()
        .enumerate()
        .filter(|&(_, &b)| b == 0)
        .nth(nhandles - 1)
        .map_or(bytes.len(), |(i, _)| i + 1);
    bytes.split_at(end)
}

/// A key: not empty, no `=`, no NUL.
fn key_ok(key: &[u8]) -> bool {
    !key.is_empty() && !key.iter().any(|&b| b == b'=' || b == 0)
}

/// A working directory: absolute, and a valid path after its leading `/`.
fn cwd_ok(cwd: &[u8]) -> bool {
    cwd.first() == Some(&b'/') && path::check_bytes(cwd, true).is_ok()
}

/// A field: its two-byte length, then its bytes. `BAD_MESSAGE` past 65 535 bytes.
fn field(w: &mut Writer<'_>, bytes: &[u8]) -> Result<(), Status> {
    let len = u16::try_from(bytes.len()).map_err(|_| BAD_MESSAGE)?;
    w.u16(len)?;
    w.bytes(bytes)
}

/// A field written by [`field`].
fn read_field<'a>(r: &mut Reader<'a>) -> Result<&'a [u8], Status> {
    let len = usize::from(r.u16()?);
    r.take(len)
}
