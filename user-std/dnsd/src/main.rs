//! `dnsd`, the name service (phase 11 networking spec §5.5; milestone 3 plan, Task 4). `init`
//! starts it in the second stage, after `netd`, with a view of `/boot`, `/etc` (for
//! `/etc/hosts`) and `/svc/net`: an ordinary `netd` client with no grant.
//!
//! 1. Opens `/svc/net` (waiting up to 2 s) and asks `netd` for its status, so it knows the DNS
//!    servers before it serves anyone; only then serves `/svc/dns` (an open of `""` on
//!    `outgoing`), and logs `dnsd: serving /svc/dns`. If `netd` cannot be reached it serves
//!    anyway, refusing every query that needs a server `UNAVAILABLE` until the reopen 1 s
//!    later (as below) finds `netd`.
//! 2. Answers `Resolve { name, timeout_ms }` with `Resolved { ttl_s, addrs }`, or a bare status:
//!    `NOT_FOUND`, `TIMED_OUT`, `UNAVAILABLE`, `BUSY` or `INVALID` (`sumi_proto::dns`). The
//!    decisions are the library's resolver (`dnsd::resolver`); the program carries out its
//!    actions. A request answered without a server (the name rules, `localhost`, a dotted
//!    quad, `/etc/hosts`, the cache) never waits on `netd`. Before any other request, a server
//!    list that is unknown, empty for 1 s (asked as `netd` starts, before its DHCP lease) or
//!    older than 5 s is asked again at once (at most once per that time), so the request is
//!    answered from a fresh list. Each query try is its own UDP socket in `netd`, bound to
//!    port 0 (a random ephemeral port) and connected to its server's port 53, so `netd` admits
//!    only that peer; after each request on a socket the loop polls it, as `sumi-net` asks.
//!    `/etc/hosts` is read again (its first 64 KiB) when its size or modification time changed
//!    since the last lookup; a missing file names nothing.
//! 3. When `netd` goes (its connection closes, or a status call finds it gone), every pending
//!    query is answered `UNAVAILABLE`, the server list is forgotten, and `/svc/net` is opened
//!    again after 1 s, doubling after each failure up to 32 s (plan decision 9); `dnsd` does not
//!    exit. On each reconnect it asks the status again before any query needs it. A query
//!    socket refused with `Reset`, or a connection that cannot be watched, counts as `netd`
//!    gone.
//! 4. One port loop: the server and its connections, each query socket's control channel, the
//!    connection to `netd`, a reopen's answer, a timer for the resolver's next wake and the
//!    reopen, and the lifecycle channel (`STOP`).
//!
//! Logs: `dnsd: serving /svc/dns`; `dnsd: netd gone; opening /svc/net again`; `dnsd: /svc/net
//! open again`; trouble lines (a dropped reply, a query socket that could not be opened, a
//! status `netd` did not give, `/etc/hosts` unreadable), at most 8 per 10 s; the rest are
//! counted in one line, `dnsd: N more lines not logged`, when the window ends (the timer
//! wakes for it; `dnsd::trouble`).
//!
//! Exit codes: 0 a `STOP`; 1 a bootstrap handle is missing; 3 no port, timer or server; 4 the
//! port failed.

#[cfg(target_os = "sumi")]
mod program;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `dnsd` runs only on Sumi; on the host its library is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("dnsd runs on Sumi");
}
