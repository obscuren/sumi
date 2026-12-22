//! The words for a `privd` or `netd` that did not do what was asked. Apart from the client that
//! says them, so that the host tests read them.

use super::change::no_interface;
use super::parse::Change;

/// Why there was nobody to give a permission, or to ask the person for it.
pub(crate) const PRIVD_UNAVAILABLE: &str =
    "privd is not available, or it cannot reach the network service or show the admin box";

/// Why `privd` gave no grant for `what` (the action as the admin box words it), for the person;
/// `None` for a status there are no words for. `UNAVAILABLE` is what `privd` answers when it
/// cannot reach `netd`, for a change's grant and for the list of sockets, or `dispd`, for the
/// admin box. `NOT_FOUND` is not `privd`'s: `/svc/privilege` is not in the program's view.
pub(super) fn grant_refusal(status: sumi_proto::Status, what: &str) -> Option<String> {
    use sumi_proto::{BUSY, CANCELLED, NOT_FOUND, Status, UNAVAILABLE, from_error};
    const ACCESS_DENIED: Status = from_error(sumi_abi::Error::AccessDenied);
    Some(match status {
        ACCESS_DENIED => format!("not allowed: {what}"),
        CANCELLED => "cancelled".into(),
        BUSY => "privd is busy; try again".into(),
        UNAVAILABLE => PRIVD_UNAVAILABLE.into(),
        NOT_FOUND => format!("this program may not ask to {what}"),
        _ => return None,
    })
}

/// Why `netd` did not make `change`, for the person: its own reason when it gave one.
pub(super) fn refusal(change: &Change, e: &sumi_net::NetError) -> String {
    use sumi_net::NetError;
    match (e, change) {
        (NetError::Declined(why), Change::Save) => format!("/etc/net.conf was not saved: {why}"),
        (NetError::Declined(why), _) => why.clone(),
        (NetError::AccessDenied, _) => "not allowed".into(),
        (NetError::NotFound, Change::Configure { iface, .. } | Change::Renew { iface }) => {
            no_interface(iface)
        }
        (NetError::Invalid, Change::Renew { iface }) => {
            format!("{iface} has no lease to renew: it is down or has a fixed address")
        }
        (NetError::Invalid, Change::Configure { .. }) => {
            "the network service refused this setting".into()
        }
        // The request may have been carried out before the answer was lost.
        (NetError::Reset | NetError::Deadline, _) => format!(
            "{}; run net to see whether the change was made",
            no_answer(e)
        ),
        _ => no_answer(e),
    }
}

/// Why `netd` gave no usable answer, for the person.
pub(super) fn no_answer(e: &sumi_net::NetError) -> String {
    use sumi_net::NetError;
    match e {
        NetError::Reset => "the network service went away before it answered".into(),
        NetError::Deadline => "the network service did not answer in time".into(),
        NetError::Unreachable => "the network service is not available".into(),
        NetError::NoMemory => "out of memory".into(),
        NetError::Busy => "the network service is busy".into(),
        other => format!("the network service: {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use sumi_net::NetError;

    use super::super::fixtures::up;
    use super::*;

    /// Why `privd` gave no grant.
    #[test]
    fn grant_refusals_say_why() {
        use sumi_abi::Error;
        use sumi_proto::{BUSY, CANCELLED, IO, NOT_FOUND, UNAVAILABLE, from_error};
        for what in [
            "change the network settings of net0",
            "list every program's network connections",
        ] {
            assert_eq!(
                grant_refusal(UNAVAILABLE, what),
                Some(
                    "privd is not available, or it cannot reach the network service or show \
                     the admin box"
                        .into()
                )
            );
            assert_eq!(
                grant_refusal(NOT_FOUND, what),
                Some(format!("this program may not ask to {what}"))
            );
            assert_eq!(
                grant_refusal(from_error(Error::AccessDenied), what),
                Some(format!("not allowed: {what}"))
            );
            assert_eq!(grant_refusal(CANCELLED, what), Some("cancelled".into()));
            assert_eq!(
                grant_refusal(BUSY, what),
                Some("privd is busy; try again".into())
            );
            assert_eq!(grant_refusal(IO, what), None);
        }
    }

    /// `netd`'s own reason is kept; a bare status is said in words that fit the request.
    #[test]
    fn refusals_say_why() {
        let renew = Change::Renew {
            iface: "net0".into(),
        };
        let declined = |why: &str| NetError::Declined(why.into());
        for (change, e, line) in [
            (
                &up("net0"),
                declined("net0 is down in /etc/net.conf"),
                "net0 is down in /etc/net.conf",
            ),
            (
                &Change::Save,
                declined("read-only"),
                "/etc/net.conf was not saved: read-only",
            ),
            (
                &renew,
                NetError::Invalid,
                "net0 has no lease to renew: it is down or has a fixed address",
            ),
            (
                &up("net0"),
                NetError::Invalid,
                "the network service refused this setting",
            ),
            (
                &up("net7"),
                NetError::NotFound,
                "no interface net7: no network device, or it is still starting",
            ),
            // `netd` without a card.
            (
                &renew,
                NetError::NotFound,
                "no interface net0: no network device, or it is still starting",
            ),
            (&up("net0"), NetError::AccessDenied, "not allowed"),
        ] {
            assert_eq!(refusal(change, &e), line);
        }
        // With no answer nobody knows whether the change was made, and it does not say.
        for e in [NetError::Reset, NetError::Deadline] {
            let line = refusal(&up("net0"), &e);
            assert!(
                line.ends_with("; run net to see whether the change was made"),
                "{line}"
            );
        }
    }
}
