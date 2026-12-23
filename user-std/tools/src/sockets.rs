//! What `nc` and `fetch` share over `std::net`, which is `sumi-http`'s: the words for a host that
//! cannot be found and a network call that failed, and the addresses of a name ([`resolve`]). On
//! Sumi also the connection to `netd` (`net`) of the tools that ask it more than `std::net` can:
//! `ping`, `net` and `ifconfig`, over `sumi-net`.

#[cfg(target_os = "sumi")]
pub use service::{CALL_NS, net};
pub use sumi_http::connect::resolve;
pub(crate) use sumi_http::connect::{addresses, why};

/// The connection to `netd`.
#[cfg(target_os = "sumi")]
mod service {
    use sumi_net::{Net, Sys};
    use sumi_proto::{NOT_FOUND, UNAVAILABLE};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{Handle, deadline_after};

    /// How long `netd` may take to answer.
    pub const CALL_NS: u64 = 5_000_000_000;

    /// A new connection to `/svc/net` through `view`. A socket stands on its own channel: this
    /// is needed only to open it.
    ///
    /// # Errors
    ///
    /// Why there is none, for the person.
    pub fn net(view: Handle) -> Result<Net<Sys>, String> {
        Net::open(Sys, view, deadline_after(CALL_NS)).map_err(|status| match status {
            NOT_FOUND => "no /svc/net here".into(),
            UNAVAILABLE => "the network service is not running, or still starting".into(),
            other => format!("/svc/net: {}", StatusName(other)),
        })
    }
}
