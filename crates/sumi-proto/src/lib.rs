//! The wire formats of Sumi's protocols (design spec §10.2–§10.5, §11, §13).
//!
//! Every message is a 16-byte [`Header`] (`txid`, `ordinal`, `status`, `flags`, little-endian)
//! and a body. Requests carry a nonzero `txid`; a reply carries its request's `txid` and
//! `ordinal` and a status; events (messages nobody asked for) carry `txid` 0. A reply whose
//! status is not [`OK`] is a bare header.
//!
//! Each message type has `encode(&self, buf) -> Result<usize, Status>`, which writes the whole
//! message (header included, `txid` 0: [`header::set_txid`] or `sumi_rt::call` sets it) and
//! returns its length, and `decode(buf) -> Result<Self, Status>`. Decoders parse untrusted
//! bytes: anything malformed, truncated, longer than its encoding, of another ordinal, or with
//! header flags set is [`BAD_MESSAGE`], never a panic, an out-of-bounds index or an unbounded
//! loop (every loop is bounded by a count that each step consumes input for). An encoder
//! refuses ([`BAD_MESSAGE`]) whatever the decoder would refuse, so what encodes decodes; a
//! buffer too small is `Error::Invalid`'s status.
//!
//! The handles a message carries are not part of its bytes: each message type documents
//! which it carries, in order (`HANDLES`, or `handles()` where the count varies).
//!
//! `no_std`, with `alloc` only for messages that hold a list, and no system calls: `sumi-rt`,
//! the services and host-tested crates such as `sumi-ns` share it.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod accounts;
pub mod app;
pub mod block;
pub mod ctl;
pub mod device;
pub mod devices;
pub mod dir;
pub mod dns;
pub mod echo;
pub mod file;
pub mod header;
pub mod homes;
pub mod kura;
pub mod input;
pub mod keeper;
pub mod lifecycle;
pub mod llm;
pub mod log;
pub mod net;
pub mod netdev;
pub mod path;
pub mod power;
pub mod privilege;
pub mod rescue;
pub mod rtc;
pub mod scanout;
pub mod screen;
pub mod sessions;
pub mod startup;
pub mod storage;
pub mod term;
pub mod window;

#[cfg(test)]
mod tests;

pub use header::{HEADER_LEN, Header};
pub use sumi_abi::{MsiInfo, Stamp};

use sumi_abi::Error;

/// A protocol status: [`OK`], a kernel [`Error`] code (−1 to −12, see [`from_error`]), or one
/// of the protocol's own codes below.
pub type Status = i32;

/// Success.
pub const OK: Status = 0;
/// Nothing at that path.
pub const NOT_FOUND: Status = -100;
/// A path walks through something that is not a directory.
pub const NOT_DIR: Status = -101;
/// The node does not support the request.
pub const UNSUPPORTED: Status = -102;
/// A mounted server is gone or full.
pub const UNAVAILABLE: Status = -103;
/// A path breaks the rules of [`path`].
pub const BAD_PATH: Status = -104;
/// A device error.
pub const IO: Status = -105;
/// A message that does not decode.
pub const BAD_MESSAGE: Status = -106;
/// The resource has its one user already (a second input reader, a ninth block client).
pub const BUSY: Status = -107;
/// No room: a limit of the server's is reached (`ramfsd`'s memory, or a user's share of it or
/// of its files; `accountd`'s most users).
pub const NO_SPACE: Status = -108;
/// Something exists already under that name or path.
pub const EXISTS: Status = -109;
/// A directory to remove, or to rename over, holds something.
pub const NOT_EMPTY: Status = -110;
/// The user cancelled (the admin box's Esc, plan 7d Task 5).
pub const CANCELLED: Status = -111;
/// The two paths are on different volumes (a rename or a link cannot cross them).
pub const CROSS_DEVICE: Status = -112;
/// Account removal would discard saved home history, including a point still draining.
pub const HAS_HISTORY: Status = -113;
/// The request would copy data with a copy quarantined as damaged (Kura protection): repair
/// or scrub it first. It does not clear by waiting, unlike [`BUSY`]. `kura system try` and
/// `keep` (KuraFS 6L-3) answer it too for a system that is not one committed, attached sealed
/// volume, or whose manifest cannot be read (6L-3b, clean-up wave A), which a repair may clear.
pub const DAMAGED: Status = -114;
/// The thing named was not made for this system: a trial system whose architecture, pool
/// format or feature bits this system cannot use, or that carries no manifest or one in another
/// form saying so (KuraFS 6L-3b, `kura system try` and `keep`). Waiting, a scrub or a repair
/// does not clear it. A manifest that cannot be read is [`DAMAGED`] instead.
pub const INCOMPATIBLE: Status = -115;
/// What the client told a person about the thing named may no longer be so, and nothing was done:
/// the model that a question is for has another place now ([`llm::Ask::place`]), another server or
/// model stands behind the same words, or the service was started again and can no longer tell.
/// Waiting does not help. The client looks again and shows what it finds before it asks once more.
pub const CHANGED: Status = -116;
/// The ABI's permission refusal, carried as a bare reply on protected recovery requests.
pub const ACCESS_DENIED: Status = from_error(Error::AccessDenied);

/// The status that passes the kernel error `e` through.
pub const fn from_error(e: Error) -> Status {
    // Error codes are −1 to −12: they fit.
    e as i64 as Status
}

/// The bits a file's mode may have (`Stat`, `Mkdir`, `SetMode`): read, write and search for
/// the owner, the group and others (`0o777`), and above them the sticky bit (`0o1000`) and two
/// bits no server gives a meaning (`0o6000`).
pub const MODE_BITS: u16 = 0o7777;

/// The longest path, in bytes (spec §10.3).
pub const PATH_MAX: usize = 1024;
/// The longest component of a path (a name), in bytes.
pub const NAME_MAX: usize = 255;

/// Node kinds (`OnOpen`, `ReadDir` entries, `Stat`).
pub mod kind {
    /// A directory: speaks the directory protocol.
    pub const DIR: u32 = 1;
    /// A file: speaks the file protocol.
    pub const FILE: u32 = 2;
    /// A service: speaks its own protocol.
    pub const SERVICE: u32 = 3;
    /// A mount the namespace service has not looked into (`ReadDir` only).
    pub const REMOTE: u32 = 4;

    /// Whether `kind` is one of the kinds above.
    pub const fn valid(kind: u32) -> bool {
        matches!(kind, DIR | FILE | SERVICE | REMOTE)
    }
}
