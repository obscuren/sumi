//! `dnsd`, the name service (phase 11 networking spec §5.5; milestone 3 plan, Task 3): the
//! parts with no system calls, tested on the host. The program (`src/main.rs`,
//! `src/program.rs`; milestone 3 Task 4) carries out the [`resolver::Action`]s over `sumi-net`
//! and a port loop on Sumi.
//!
//! - [`name`]: the name rules (at most 253 bytes, labels of 1–63 letters, digits, `-` and
//!   `_`, a final `.` dropped, ASCII case ignored) and dotted-quad names.
//! - [`wire`]: the DNS message format: the query `dnsd` sends, and the checks a reply passes
//!   before any of it is used (NET9).
//! - [`hosts`]: `/etc/hosts`, IPv4 lines only.
//! - [`cache`]: the bounded cache, TTLs clamped, negative answers kept 30 s.
//! - [`limits`]: outstanding queries, 8 per app and 32 in all.
//! - [`resolver`]: the state machine that takes events (a request, a reply, the time, the
//!   server list, a client or `netd` gone) and returns actions (open a query socket, close
//!   it, answer a client, ask `netd` for its status).
//! - [`trouble`]: the limit on the program's trouble lines, 8 per 10 s as `netd`'s.
//! - [`backoff`]: the waits before each reopen of `/svc/net`, 1 s doubling up to 32 s.

pub mod backoff;
pub mod cache;
pub mod hosts;
pub mod limits;
pub mod name;
pub mod resolver;
pub mod trouble;
pub mod wire;

pub use sumi_proto::net::Ipv4;

#[cfg(test)]
mod tests;
