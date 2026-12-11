//! The start-up message (consoles spec §11.2; phase 7.5b spec §5.1; phase 7.7 spec §4.5): a
//! program's arguments (its own name first), its environment, its working directory, which
//! of its streams are the console's, and whether its starter marks the start as one with
//! more authority than whoever chose its environment. Its spawner passes it in the bootstrap
//! message after the handle names (see `sumi_abi::SYS_SPAWN`). The kernel carries the bytes
//! unread; the program decodes them at start ([`split_bootstrap`], then [`Startup::decode`]).
//!
//! Encoding, little-endian, nothing after it:
//!
//! ```text
//! b"SU", version u8 = 3, argc u16, envc u16,
//! argc × (u16 len, bytes),
//! envc × (u16 key_len, key, u16 value_len, value),
//! u16 cwd_len, cwd,
//! terminal u8,
//! flags u8
//! ```
//!
//! Arguments and values are any bytes. A key is not empty and holds no `=` and no NUL. The
//! working directory is absolute and follows [`path`]'s rules (it is a path in the process's
//! own namespace). At most [`STARTUP_COUNT_MAX`] arguments and as many variables. In
//! `terminal`, bit i says that the stream `fd:i` (0 to 2) is the console's; bits 3 to 7 are
//! zero. In `flags`, bit 0 is [`FLAG_SECURE`]; bits 1 to 7 are zero.
//!
//! Older versions are still read: version 2 is the same without `flags` (no flag is set), and
//! version 1 without `terminal` either (no stream is marked). Neither can carry a flag. No
//! bytes at all are the empty start-up ([`Startup::empty`]): what a program started without
//! one (by `init`, a test, a `no_std` spawner) sees.
//!
//! **The mark** ([`FLAG_SECURE`], phase 7.7 Task 8; invariant A8). A starter that gives a
//! program more authority than whoever asked for it has (a broker: `privd`, for `sudo`) sets
//! it: the environment, the working directory and the view the program gets come from
//! someone with less authority than the program, and the program must not load code by
//! them. It is the starter's to set, for that one child: a program's own children start
//! without it unless that program sets it again. A C program acts on it (`sumi-posix`:
//! `AT_SECURE`, and the system image through the handle `sys`); a Rust program loads no
//! code at run time and ignores it.

use alloc::vec::Vec;

use crate::header::{Reader, Writer};
use crate::{BAD_MESSAGE, Status, path};

/// The first bytes of a start-up message.
const MAGIC: &[u8; 2] = b"SU";
/// The version this module writes.
const VERSION: u8 = 3;
/// The version before the flags, still read.
const VERSION_NO_FLAGS: u8 = 2;
/// The version before the terminal marks, still read.
const VERSION_UNMARKED: u8 = 1;
/// The bits of [`Startup::terminal`] that name a stream: `fd:0`, `fd:1` and `fd:2`.
pub const TERMINAL_STREAMS: u8 = 0b111;
/// The bit of [`Startup::flags`] that says the environment comes from someone with less
/// authority than the program is started with (see the module docs).
pub const FLAG_SECURE: u8 = 1;
/// The bits of [`Startup::flags`] that mean something.
pub const FLAGS: u8 = FLAG_SECURE;
/// The most arguments, and the most variables, a start-up message holds.
pub const STARTUP_COUNT_MAX: usize = 4096;

/// A program's arguments, environment, working directory, terminal marks and flags, borrowed
/// from the bytes they were decoded from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Startup<'a> {
    /// The program's own name first (by convention: nothing checks it).
    pub args: Vec<&'a [u8]>,
    /// `(key, value)` pairs, in order.
    pub env: Vec<(&'a [u8], &'a [u8])>,
    /// An absolute path.
    pub cwd: &'a [u8],
    /// Which of the program's streams are the console's: bit i is set when its starter says
    /// `fd:i` is (phase 7.5b spec §5.1). A stream is a terminal for the program only if it
    /// also holds a job connection; a redirected stream is never marked
    /// ([`child_terminal`]). Only [`TERMINAL_STREAMS`]' bits may be set.
    pub terminal: u8,
    /// What the starter says of the start: [`FLAG_SECURE`], or nothing. Only [`FLAGS`]' bits
    /// may be set.
    pub flags: u8,
}

impl Startup<'static> {
    /// No arguments, no environment, working directory `/`, no stream marked a terminal, no
    /// flag: what no start-up bytes mean.
    pub fn empty() -> Startup<'static> {
        Startup {
            args: Vec::new(),
            env: Vec::new(),
            cwd: b"/",
            terminal: 0,
            flags: 0,
        }
    }
}

impl<'a> Startup<'a> {
    /// The bytes its encoding takes (a host test pins it to what [`Startup::encode`] writes).
    pub fn encoded_len(&self) -> usize {
        let args: usize = self.args.iter().map(|a| 2 + a.len()).sum();
        let env: usize = self.env.iter().map(|(k, v)| 4 + k.len() + v.len()).sum();
        MAGIC.len() + 1 + 2 + 2 + args + env + 2 + self.cwd.len() + 1 + 1
    }

    /// Writes the message (version 3) to `out`; returns its length. `BAD_MESSAGE` for what
    /// [`Startup::decode`] would refuse (too many arguments or variables, a bad key or working
    /// directory, a terminal mark that names no stream, a flag that means nothing) or a field
    /// longer than 65 535 bytes; `Error::Invalid`'s status if `out` is too small (nothing is
    /// written past it).
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Status> {
        if self.args.len() > STARTUP_COUNT_MAX || self.env.len() > STARTUP_COUNT_MAX {
            return Err(BAD_MESSAGE);
        }
        if !self.env.iter().all(|(k, _)| key_ok(k)) || !cwd_ok(self.cwd) {
            return Err(BAD_MESSAGE);
        }
        if self.terminal & !TERMINAL_STREAMS != 0 || self.flags & !FLAGS != 0 {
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
        w.u8(self.terminal)?;
        w.u8(self.flags)?;
        Ok(w.len())
    }

    /// The start-up message in `bytes`: the empty start-up for no bytes, otherwise exactly one
    /// encoding, of version 3, of version 2 (no flags byte: no flag is set) or of version 1
    /// (no terminal byte either: no stream is marked). `BAD_MESSAGE` for anything else:
    /// another magic or version, a count past [`STARTUP_COUNT_MAX`], a bad key or working
    /// directory, a terminal mark that names no stream, a flag that means nothing, bytes
    /// missing or left over. Never panics; each loop runs at most [`STARTUP_COUNT_MAX`] times
    /// and consumes input on each step.
    pub fn decode(bytes: &'a [u8]) -> Result<Startup<'a>, Status> {
        if bytes.is_empty() {
            return Ok(Startup::empty());
        }
        let mut r = Reader::new(bytes);
        if r.take(MAGIC.len())? != MAGIC {
            return Err(BAD_MESSAGE);
        }
        let version = r.u8()?;
        if !matches!(version, VERSION | VERSION_NO_FLAGS | VERSION_UNMARKED) {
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
        let terminal = if version == VERSION_UNMARKED {
            0
        } else {
            r.u8()?
        };
        let flags = if version == VERSION { r.u8()? } else { 0 };
        if terminal & !TERMINAL_STREAMS != 0 || flags & !FLAGS != 0 {
            return Err(BAD_MESSAGE);
        }
        r.end()?;
        Ok(Startup {
            args,
            env,
            cwd,
            terminal,
            flags,
        })
    }
}

/// The terminal marks a program gives a child (phase 7.5b spec §5.1): the child's `fd:i` is
/// marked only when the child inherits the program's own `fd:i` (`inherited[i]`) and that one
/// is marked in `own` (the program's [`Startup::terminal`]). A stream the program redirects
/// (a file, a pipe) is never marked, whatever it was for the program itself.
pub fn child_terminal(own: u8, inherited: [bool; 3]) -> u8 {
    let mut marks = 0;
    for (i, &kept) in inherited.iter().enumerate() {
        if kept {
            marks |= own & (1 << i);
        }
    }
    marks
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
