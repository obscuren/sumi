//! `modeld`, the model service (assistant design §4.1): puts a program's question to a language
//! model over the network, and hands it the answer piece by piece on `/svc/model`
//! ([`sumi_proto::model`]). `init` starts it in the second stage, after `dnsd`, with a view of
//! `/sys` and `/etc` (for the certificates and `/etc/models.toml`), `/svc/net` and `/svc/dns`: an
//! ordinary client of `netd` and `dnsd`, with no grant.
//!
//! 1. Serves `/svc/model`. Which models there are is in `/etc/models.toml`, which only an
//!    administrator can change. The file is looked at for each `List` and `Ask`, and read again when
//!    its size or modification time has changed. A missing file lists no models. ([`file`])
//! 2. One port loop holds every client's connection: the order of its requests, the limits, the
//!    times, and the slots ([`questions`]). The loop never waits for a model's server, for `netd`
//!    or for a thread, only for the disk where the list of models is.
//! 3. Each question has a worker, a thread that finds the server, connects, does TLS, asks, and
//!    reads the answer ([`worker`]). It tells the loop of a piece, and of its end, by a packet on the
//!    port.
//! 4. One helper thread breaks the connections of answers that were cancelled, because `netd` may
//!    take long to answer that. The worker then ends, and with it its slot is free.
//!
//! Logs: `modeld: serving /svc/model`; for each answer, when its worker has ended,
//! `modeld: NAME: QUESTION bytes, ANSWER bytes, SECONDS s, RESULT`, with `whole`, `cut short`,
//! `cancelled` or `failed`; `modeld: /etc/models.toml: REASON`, when that changes; trouble with a
//! thread or the timer. **Never a question, an answer or a server's words.**
//!
//! Exit codes: 0 a `STOP`; 1 a bootstrap handle is missing; 3 no port, timer, helper or server; 4
//! the port failed.

#[cfg(any(test, target_os = "sumi"))]
mod file;
#[cfg(target_os = "sumi")]
mod program;
#[cfg(any(test, target_os = "sumi"))]
mod questions;
#[cfg(any(test, target_os = "sumi"))]
mod worker;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `modeld` runs only on Sumi; on the host its parts are what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("modeld runs on Sumi");
}
