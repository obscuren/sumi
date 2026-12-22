//! Making a change over [`NetOps`]: the grant, the one request on it, then a look at the settings
//! until they show it. [`make_change`] does it for `net` and [`run_ifconfig`] for `ifconfig`.

use std::process::ExitCode;

use sumi_net::{FileState, Iface, Ipv4, Setting, StatusReply};
use sumi_proto::net::{MAX_PREFIX, gateway_on_network};

use super::parse::{Change, Ifconfig};
use super::show::{addr_text, iface_line, in_order, netmask, settings_line, show_ifconfig};
use crate::Out;

/// The interface whose configure grant `net save` asks for: `netd` takes a `Save` on any
/// configure grant (owner's answer of 21 December 2026).
const SAVE_GRANT: &str = "net0";

/// Why an interface that could be there is not.
const NO_DEVICE: &str = "no network device, or it is still starting";

/// That there is no interface `name`, and why.
pub(super) fn no_interface(name: &str) -> String {
    format!("no interface {name}: {NO_DEVICE}")
}

/// What [`NetOps::look_again`] waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awaited {
    /// A `netd` that starts again.
    Restart,
    /// The interface's link, or its driver that starts again.
    Link,
    /// An address from DHCP.
    Lease,
}

/// What making a change asks of `privd` and `netd`: `Client` on Sumi, a fake in the tests.
/// Every error is the line for the person, without the tool's name.
pub trait NetOps {
    /// Every interface's settings, as they are now.
    ///
    /// # Errors
    ///
    /// Why they could not be read.
    fn status(&mut self) -> Result<StatusReply, String>;

    /// Asks for the grant that allows changing `iface` (the person may have to approve it).
    ///
    /// # Errors
    ///
    /// Why there is none: refused, cancelled, or it could not be asked for.
    fn grant(&mut self, iface: &str) -> Result<(), String>;

    /// Sends `change` on the grant.
    ///
    /// # Errors
    ///
    /// Why it was refused, or that no answer came.
    fn send(&mut self, change: &Change) -> Result<(), String>;

    /// Waits a moment for `awaited`; false once that has taken too long.
    fn look_again(&mut self, awaited: Awaited) -> bool;
}

/// Makes `change`: the grant, then the request. What to show for it once `netd` accepted it:
/// the interface's line and the `settings:` line.
///
/// # Errors
///
/// Why the change was not made, for the person. A refused grant sends no request.
pub fn make_change(change: &Change, ops: &mut impl NetOps) -> Result<String, String> {
    // No password is asked for a save that cannot work. (`netd` refuses it too.)
    if *change == Change::Save
        && let Ok(status) = ops.status()
        && let FileState::Refused { line } = status.file
    {
        return Err(match line {
            0 => "/etc/net.conf could not be read at boot; fix the file first".into(),
            _ => format!("/etc/net.conf was refused at boot (line {line}); fix the file first"),
        });
    }
    let iface = match change {
        Change::Configure { iface, .. } | Change::Renew { iface } => iface,
        Change::Save => SAVE_GRANT,
    };
    ops.grant(iface)?;
    carry_out(change, iface, ops)
}

/// Sends `change` on the grant for `iface`, and what to show for it, as [`make_change`].
fn carry_out(change: &Change, iface: &str, ops: &mut impl NetOps) -> Result<String, String> {
    ops.send(change)?;
    Ok(match settled_status(change, ops) {
        Ok(status) => show_changed(change, iface, &status),
        // Accepted is not undone by a status that cannot be read.
        Err(why) => {
            format!("accepted, but the settings cannot be shown yet: {why}; run net to see them\n")
        }
    })
}

/// The status after `change` was accepted, once it shows what the change did or
/// [`NetOps::look_again`] gives up. The change was made either way.
fn settled_status(change: &Change, ops: &mut impl NetOps) -> Result<StatusReply, String> {
    loop {
        let status = ops.status();
        match still_awaited(change, &status) {
            Some(awaited) if ops.look_again(awaited) => {}
            _ => return status,
        }
    }
}

/// What has to happen before `status` shows what `change` did; `None` if it does. `netd` answers
/// before two things are done: one that has no device answers `up` and then starts again to get
/// it, so for a while there is no status or no such interface; and `dhcp`, `renew` and `up` are
/// answered before a lease comes (a renew drops the old one first). An interface that is there
/// and not up although `netd` took `up` has no link, or its driver starts again.
fn still_awaited(change: &Change, status: &Result<StatusReply, String>) -> Option<Awaited> {
    let Ok(status) = status else {
        return Some(Awaited::Restart);
    };
    let (iface, brings_up) = match change {
        Change::Configure {
            iface,
            setting: Setting::Up,
        } => (iface, true),
        Change::Configure {
            iface,
            setting: Setting::Dhcp,
        }
        | Change::Renew { iface } => (iface, false),
        _ => return None,
    };
    match status.interfaces.iter().find(|i| i.name == *iface) {
        Some(i) if i.up => i.addr.is_none().then_some(Awaited::Lease),
        Some(_) => brings_up.then_some(Awaited::Link),
        None => brings_up.then_some(Awaited::Restart),
    }
}

/// The line of `iface` and the `settings:` line. Between them, why it is not up although
/// `change` did not take it down ([`not_up`]).
fn show_changed(change: &Change, iface: &str, status: &StatusReply) -> String {
    let line = match status.interfaces.iter().find(|i| i.name == iface) {
        Some(i) => iface_line(i, iface.len()) + &not_up(change, i),
        // A save names no interface, so none is missed.
        None if *change == Change::Save => String::new(),
        None => format!("{iface}  not there: {NO_DEVICE}\n"),
    };
    line + &settings_line(&status.file)
}

/// Why `iface` is not up after `change`, in a line; empty if it is up, or `change` does not say
/// that it should be. `netd` does not tell a missing link from an interface that was taken down,
/// but it shows no address of one taken down, and does not renew its lease.
fn not_up(change: &Change, iface: &Iface) -> String {
    let name = &iface.name;
    let link = format!("{name} is set up, but it has no link, or its driver is starting again\n");
    match change {
        _ if iface.up => String::new(),
        _ if iface.addr.is_some() => link,
        Change::Renew { .. } => link,
        Change::Configure { setting, .. } => match setting {
            Setting::Up => link,
            Setting::Down => String::new(),
            // Its address would show if it had not been taken down.
            Setting::Static { .. } => {
                format!("{name} is set, but it was taken down; net up {name} brings it up again\n")
            }
            Setting::Dhcp => format!(
                "{name} is set, but it has no link or was taken down; if it was taken down, \
                 net up {name} brings it up again\n"
            ),
        },
        Change::Save => String::new(),
    }
}

/// Ends `tool`: `shown` goes on standard output, or `tool: <why>` on standard error. The exit
/// status: 0 done, 1 not.
pub fn finish(tool: &'static str, shown: Result<String, String>) -> ExitCode {
    let (code, text, said) = ending(tool, shown);
    // `Out` decides what a closed standard output means.
    Out::new(tool).put(text.as_bytes());
    eprint!("{said}");
    ExitCode::from(code)
}

/// `tool`'s exit status, standard output and standard error.
fn ending(tool: &str, shown: Result<String, String>) -> (u8, String, String) {
    match shown {
        Ok(text) => (0, text, String::new()),
        Err(why) => (1, String::new(), format!("{tool}: {why}\n")),
    }
}

/// What `ifconfig` shows for `asked`: the interfaces, or a change made as `net` makes it.
///
/// # Errors
///
/// Why it could not be shown or was not made, for the person.
pub fn run_ifconfig(asked: &Ifconfig, ops: &mut impl NetOps) -> Result<String, String> {
    match asked {
        Ifconfig::ShowAll => {
            let status = ops.status()?;
            Ok(in_order(&status).0.into_iter().map(show_ifconfig).collect())
        }
        Ifconfig::Show(name) => find_iface(&ops.status()?, name).map(show_ifconfig),
        Ifconfig::Change(change) => make_change(change, ops),
        Ifconfig::Inet {
            iface,
            addr,
            prefix,
        } => {
            // No password is asked for what cannot be done. The person may take minutes over
            // it, so what is kept is what there is after that.
            let before = ops.status()?;
            let before = find_iface(&before, iface)?;
            readdress(before, *addr, *prefix)?;
            ops.grant(iface)?;
            let now = ops.status()?;
            let now = find_iface(&now, iface)?;
            let change = readdress(now, *addr, *prefix)?;
            still_there(before, now)?;
            let shown = carry_out(&change, iface, ops)?;
            Ok(shown + &no_gateway(&change))
        }
    }
}

fn find_iface<'a>(status: &'a StatusReply, name: &str) -> Result<&'a Iface, String> {
    let found = status.interfaces.iter().find(|i| i.name == name);
    found.ok_or_else(|| no_interface(name))
}

/// Whether `now` still has what `before` had to keep.
///
/// # Errors
///
/// That the gateway, or every DNS server, has gone, for the person. While a lease is renewed
/// `netd` shows neither its gateway nor its servers (only those set by hand), and an address
/// set just then would drop them. If they are gone for good, the next try finds nothing to miss.
fn still_there(before: &Iface, now: &Iface) -> Result<(), String> {
    let gone = if before.gateway.is_some() && now.gateway.is_none() {
        "gateway has"
    } else if !before.dns.is_empty() && now.dns.is_empty() {
        "DNS servers have"
    } else {
        return Ok(());
    };
    Err(format!(
        "{}'s {gone} gone in the meantime, as while a lease is renewed; nothing was changed, \
         try again",
        now.name
    ))
}

/// What to add for a `change` to a fixed address with no gateway, which an address alone gives
/// when there was none to keep: nothing beyond the network can be reached.
fn no_gateway(change: &Change) -> String {
    let Change::Configure {
        iface,
        setting:
            Setting::Static {
                addr,
                prefix,
                gateway: None,
                ..
            },
    } = change
    else {
        return String::new();
    };
    if *prefix == MAX_PREFIX {
        return format!(
            "{iface} has no gateway, and a /{prefix} can have none: no other machine can be \
             reached\n"
        );
    }
    let network = u32::from_be_bytes(*addr) & netmask(*prefix);
    format!(
        "{iface} has no gateway: only {}/{prefix} can be reached; use net static {iface} \
         {}/{prefix} gateway G [dns D...] to set one\n",
        addr_text(network.to_be_bytes()),
        addr_text(*addr)
    )
}

/// The change that gives `iface` the fixed address `addr`/`prefix` and keeps the gateway and the
/// DNS servers it has now (plan decision 7).
///
/// # Errors
///
/// Why they cannot be kept, for the person: `netd` shows none of an interface that was taken
/// down (one that only lacks its link keeps showing them, once it has an address), and it
/// refuses a gateway that is not another machine on the new address's network.
fn readdress(iface: &Iface, addr: Ipv4, prefix: u8) -> Result<Change, String> {
    let name = &iface.name;
    if !iface.up && iface.addr.is_none() {
        return Err(format!(
            "{name} is down or has no link; bring it up first or use net static"
        ));
    }
    if let Some(gateway) = iface.gateway
        && !gateway_on_network(addr, prefix, gateway)
    {
        let cidr = format!("{}/{prefix}", addr_text(addr));
        // With a /32 no gateway can be reached.
        let other = if prefix == MAX_PREFIX {
            ""
        } else {
            "[gateway G] "
        };
        return Err(format!(
            "{name}'s gateway {} cannot be reached from {cidr}; use net static {name} \
             {cidr} {other}[dns D...]",
            addr_text(gateway)
        ));
    }
    Ok(Change::Configure {
        iface: name.clone(),
        setting: Setting::Static {
            addr,
            prefix,
            gateway: iface.gateway,
            dns: iface.dns.clone(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{DNS, GATEWAY, ifconfig, lo, net0, net0_down, status, up};
    use super::*;

    /// `netd` and `privd` as the tests want them: what each call answers, and the calls made.
    #[derive(Default)]
    struct Fake {
        refuse_grant: Option<&'static str>,
        refuse_change: Option<&'static str>,
        /// What each look at the status answers, in turn; the last again and again.
        looks: Vec<Result<StatusReply, String>>,
        /// How many times it can be waited for: for `netd`, a link and a lease.
        patience: u32,
        link_patience: u32,
        lease_patience: u32,
        /// What was waited for, each time it could be.
        waits: Vec<Awaited>,
        calls: Vec<String>,
    }

    impl NetOps for Fake {
        fn status(&mut self) -> Result<StatusReply, String> {
            self.calls.push("status".into());
            if self.looks.len() > 1 {
                self.looks.remove(0)
            } else {
                self.looks[0].clone()
            }
        }

        fn grant(&mut self, iface: &str) -> Result<(), String> {
            self.calls.push(format!("grant {iface}"));
            self.refuse_grant.map_or(Ok(()), |why| Err(why.into()))
        }

        fn send(&mut self, change: &Change) -> Result<(), String> {
            self.calls.push(format!("send {change:?}"));
            self.refuse_change.map_or(Ok(()), |why| Err(why.into()))
        }

        fn look_again(&mut self, awaited: Awaited) -> bool {
            let left = match awaited {
                Awaited::Restart => &mut self.patience,
                Awaited::Link => &mut self.link_patience,
                Awaited::Lease => &mut self.lease_patience,
            };
            if *left == 0 {
                return false;
            }
            *left -= 1;
            self.waits.push(awaited);
            true
        }
    }

    /// `net`'s exit status and standard output.
    fn run(change: &Change, fake: &mut Fake) -> (u8, String) {
        let (code, text, _) = ending("net", make_change(change, fake));
        (code, text)
    }

    /// What was shown goes to standard output alone, and why it was not to standard error
    /// alone, after the tool's name.
    #[test]
    fn failures_start_with_the_tools_name() {
        assert_eq!(
            ending("net", Err("cancelled".into())),
            (1, String::new(), "net: cancelled\n".into())
        );
        assert_eq!(
            ending("ifconfig", Ok("net0\n".into())),
            (0, "net0\n".into(), String::new())
        );
    }

    /// Review Focus 1: a change refused halfway says why, exits 1 and changes nothing.
    #[test]
    fn refused_grant_changes_nothing() {
        let why = "not allowed: change the network settings of net0";
        let mut fake = Fake {
            refuse_grant: Some(why),
            looks: vec![Ok(status(vec![lo(), net0()], FileState::Same))],
            ..Fake::default()
        };
        assert_eq!(run(&up("net0"), &mut fake), (1, String::new()));
        assert_eq!(fake.calls, ["grant net0"]);
        assert_eq!(make_change(&up("net0"), &mut fake), Err(why.into()));

        // `netd` refuses after the grant: its reason is what the person reads.
        let why = "net0 is down in /etc/net.conf; net save, then net up again";
        let mut fake = Fake {
            refuse_change: Some(why),
            looks: vec![Ok(status(vec![lo()], FileState::Same))],
            ..Fake::default()
        };
        assert_eq!(run(&up("net0"), &mut fake), (1, String::new()));
        assert_eq!(make_change(&up("net0"), &mut fake), Err(why.into()));
    }

    #[test]
    fn change_prints_the_settings_line() {
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), net0_down()], FileState::Differs))],
            ..Fake::default()
        };
        let down = Change::Configure {
            iface: "net0".into(),
            setting: Setting::Down,
        };
        assert_eq!(
            run(&down, &mut fake),
            (
                0,
                "net0  down  52:54:00:12:34:56\n\
                 settings: changed since boot; net save keeps them\n"
                    .into()
            )
        );
        assert_eq!(fake.calls.len(), 3, "{:?}", fake.calls);
        assert_eq!(fake.calls[0], "grant net0");

        // `save` asks for the same grant.
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), net0()], FileState::Same))],
            ..Fake::default()
        };
        let (code, text) = run(&Change::Save, &mut fake);
        assert_eq!(code, 0);
        assert!(
            text.ends_with("\nsettings: same as /etc/net.conf\n"),
            "{text}"
        );
        assert!(
            fake.calls.contains(&"grant net0".into()),
            "{:?}",
            fake.calls
        );
    }

    /// `net save` cannot work while the file was refused at boot: no password is asked for.
    #[test]
    fn save_of_a_refused_file_asks_for_nothing() {
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo()], FileState::Refused { line: 3 }))],
            ..Fake::default()
        };
        assert_eq!(
            make_change(&Change::Save, &mut fake),
            Err("/etc/net.conf was refused at boot (line 3); fix the file first".into())
        );
        assert_eq!(fake.calls, ["status"]);
        // Not knowing is no refusal: `netd` decides.
        let mut fake = Fake {
            looks: vec![Err("no answer".into())],
            ..Fake::default()
        };
        assert_eq!(run(&Change::Save, &mut fake).0, 0);
    }

    /// `net up` on a `netd` without its device: it answers `OK` and starts again, so the first
    /// looks fail or show no `net0` yet.
    #[test]
    fn up_waits_for_netd_to_start_again() {
        let gone = || Err("the network service is starting".to_string());
        let mut fake = Fake {
            looks: vec![
                Ok(status(vec![lo()], FileState::Same)),
                gone(),
                Ok(status(vec![lo(), net0()], FileState::Same)),
            ],
            patience: 5,
            ..Fake::default()
        };
        assert_eq!(
            run(&up("net0"), &mut fake),
            (
                0,
                "net0  up  52:54:00:12:34:56  10.0.2.15/24  dhcp, lease 86400 s\n\
                 settings: same as /etc/net.conf\n"
                    .into()
            )
        );

        // It never comes back in time: the change was taken, and that is what is said.
        let mut fake = Fake {
            looks: vec![gone()],
            patience: 5,
            ..Fake::default()
        };
        assert_eq!(
            run(&up("net0"), &mut fake),
            (
                0,
                "accepted, but the settings cannot be shown yet: the network service is \
                 starting; run net to see them\n"
                    .into()
            )
        );
        // It is back, still with no device.
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo()], FileState::Same))],
            patience: 5,
            ..Fake::default()
        };
        assert_eq!(
            run(&up("net0"), &mut fake),
            (
                0,
                "net0  not there: no network device, or it is still starting\n\
                 settings: same as /etc/net.conf\n"
                    .into()
            )
        );
    }

    /// `netd` takes `dhcp`, `renew` and `up` before a lease comes (a renew drops the old one
    /// first): the tool waits a moment for the address, and says so if none came.
    #[test]
    fn dhcp_renew_and_up_wait_for_an_address() {
        let on_net0 = |setting| Change::Configure {
            iface: "net0".into(),
            setting,
        };
        let renew = Change::Renew {
            iface: "net0".into(),
        };
        let waiting = || {
            let net0 = Iface {
                up: true,
                ..net0_down()
            };
            Ok(status(vec![lo(), net0], FileState::Same))
        };
        let leased = || Ok(status(vec![lo(), net0()], FileState::Same));
        for change in [&on_net0(Setting::Dhcp), &renew, &up("net0")] {
            let mut fake = Fake {
                looks: vec![waiting(), waiting(), leased()],
                lease_patience: 5,
                ..Fake::default()
            };
            let (code, text) = run(change, &mut fake);
            assert_eq!(code, 0);
            assert!(text.contains("  10.0.2.15/24  dhcp, lease"), "{text}");
            assert_eq!(fake.waits, [Awaited::Lease; 2], "{change:?}");

            // No DHCP server: the change was made all the same.
            let mut fake = Fake {
                looks: vec![waiting()],
                lease_patience: 2,
                ..Fake::default()
            };
            assert_eq!(
                run(change, &mut fake),
                (
                    0,
                    "net0  up  52:54:00:12:34:56  no address yet, waiting for DHCP\n\
                     settings: same as /etc/net.conf\n"
                        .into()
                )
            );
        }

        // `netd` first starts again for its device, then asks for a lease: each has its wait.
        let mut fake = Fake {
            looks: vec![
                Ok(status(vec![lo()], FileState::Same)),
                Err("the network service is starting".into()),
                waiting(),
                leased(),
            ],
            patience: 2,
            lease_patience: 1,
            ..Fake::default()
        };
        assert!(run(&up("net0"), &mut fake).1.contains("  10.0.2.15/24  "));
        assert_eq!(
            fake.waits,
            [Awaited::Restart, Awaited::Restart, Awaited::Lease]
        );

        // Nothing is on its way: a down interface keeps its mark, a missing one stays missing.
        for interfaces in [vec![lo(), net0_down()], vec![lo()]] {
            let mut fake = Fake {
                looks: vec![Ok(status(interfaces, FileState::Differs))],
                patience: 5,
                lease_patience: 5,
                ..Fake::default()
            };
            assert_eq!(run(&on_net0(Setting::Dhcp), &mut fake).0, 0);
            assert_eq!(fake.waits, []);
        }
    }

    /// Plan decision 7: a new address alone does not drop the route and the DNS servers.
    #[test]
    fn inet_keeps_gateway_and_dns() {
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), net0()], FileState::Differs))],
            ..Fake::default()
        };
        let asked = ifconfig("net0 inet 10.0.2.20/24").unwrap();
        let text = run_ifconfig(&asked, &mut fake).unwrap();
        // What a change shows is `net`'s.
        assert!(text.starts_with("net0  up  "), "{text}");
        assert!(text.contains("\nsettings: changed since boot"), "{text}");
        let sent = Change::Configure {
            iface: "net0".into(),
            setting: Setting::Static {
                addr: [10, 0, 2, 20],
                prefix: 24,
                gateway: Some(GATEWAY),
                dns: vec![DNS],
            },
        };
        assert_eq!(
            fake.calls,
            [
                "status",
                "grant net0",
                "status",
                format!("send {sent:?}").as_str(),
                "status"
            ]
        );
    }

    /// The person may take minutes over the admin box: what is kept is what there is after it.
    #[test]
    fn inet_keeps_what_there_is_after_the_grant() {
        const NEW: Ipv4 = [10, 0, 2, 1];
        let renewed = |gateway| Iface {
            gateway: Some(gateway),
            dns: vec![NEW],
            ..net0()
        };
        let before = || Ok(status(vec![lo(), net0()], FileState::Same));
        let mut fake = Fake {
            looks: vec![
                before(),
                Ok(status(vec![lo(), renewed(NEW)], FileState::Same)),
            ],
            ..Fake::default()
        };
        let asked = ifconfig("net0 inet 10.0.2.20/24").unwrap();
        run_ifconfig(&asked, &mut fake).unwrap();
        let sent = Change::Configure {
            iface: "net0".into(),
            setting: Setting::Static {
                addr: [10, 0, 2, 20],
                prefix: 24,
                gateway: Some(NEW),
                dns: vec![NEW],
            },
        };
        assert_eq!(fake.calls[3], format!("send {sent:?}"));

        // Nothing is sent if they cannot be kept any more.
        for after in [
            Ok(status(vec![lo(), net0_down()], FileState::Same)),
            Ok(status(vec![lo(), renewed([10, 0, 9, 1])], FileState::Same)),
            Err("no answer".into()),
        ] {
            let mut fake = Fake {
                looks: vec![before(), after],
                ..Fake::default()
            };
            assert!(run_ifconfig(&asked, &mut fake).is_err());
            assert_eq!(fake.calls, ["status", "grant net0", "status"]);
        }
    }

    /// While a lease is renewed `netd` shows nothing of it, and for that moment there is nothing
    /// to keep. What was there before the grant must not be dropped for it: nothing is sent.
    #[test]
    fn inet_does_not_drop_what_has_just_gone() {
        let with = |addr, gateway, dns: &[Ipv4]| Iface {
            addr,
            gateway,
            dns: dns.to_vec(),
            ..net0()
        };
        let had = net0().addr;
        let asked = ifconfig("net0 inet 10.0.2.20/24").unwrap();
        for (before, after, gone) in [
            // As a renewal does it: all at once.
            (net0(), with(None, None, &[]), "gateway has"),
            (net0(), with(had, None, &[DNS]), "gateway has"),
            (net0(), with(had, Some(GATEWAY), &[]), "DNS servers have"),
            // A network with no gateway.
            (
                with(had, None, &[DNS]),
                with(None, None, &[]),
                "DNS servers have",
            ),
        ] {
            let mut fake = Fake {
                looks: [before, after]
                    .map(|net0| Ok(status(vec![lo(), net0], FileState::Same)))
                    .into(),
                ..Fake::default()
            };
            assert_eq!(
                run_ifconfig(&asked, &mut fake),
                Err(format!(
                    "net0's {gone} gone in the meantime, as while a lease is renewed; nothing \
                     was changed, try again"
                ))
            );
            assert_eq!(fake.calls, ["status", "grant net0", "status"]);
        }

        // What was not there before is not missed, and one server fewer is a change like others.
        for (before, after) in [
            (with(None, None, &[]), with(None, None, &[])),
            (with(None, None, &[]), net0()),
            (with(had, Some(GATEWAY), &[DNS, GATEWAY]), net0()),
        ] {
            let mut fake = Fake {
                looks: [before, after]
                    .map(|net0| Ok(status(vec![lo(), net0], FileState::Same)))
                    .into(),
                ..Fake::default()
            };
            run_ifconfig(&asked, &mut fake).unwrap();
            assert!(fake.calls[3].starts_with("send "), "{:?}", fake.calls);
        }
    }

    /// `netd` refuses a gateway that is not another machine on the new address's network: no
    /// password is asked for that.
    #[test]
    fn inet_away_from_the_gateway_is_refused() {
        for (line, cidr, or) in [
            ("net0 inet 192.168.1.5/24", "192.168.1.5/24", "[gateway G] "),
            // With a /32 there is none to give.
            (
                "net0 inet 10.0.2.20 netmask 255.255.255.255",
                "10.0.2.20/32",
                "",
            ),
            // The gateway's own address.
            ("net0 inet 10.0.2.2/24", "10.0.2.2/24", "[gateway G] "),
        ] {
            let mut fake = Fake {
                looks: vec![Ok(status(vec![lo(), net0()], FileState::Same))],
                ..Fake::default()
            };
            assert_eq!(
                run_ifconfig(&ifconfig(line).unwrap(), &mut fake),
                Err(format!(
                    "net0's gateway 10.0.2.2 cannot be reached from {cidr}; use net static \
                     net0 {cidr} {or}[dns D...]"
                ))
            );
            assert_eq!(fake.calls, ["status"]);
        }

        // The new network's own address, and its broadcast address.
        for (gateway, line) in [
            ([10, 0, 2, 8], "net0 inet 10.0.2.9/29"),
            ([10, 0, 2, 7], "net0 inet 10.0.2.5/29"),
        ] {
            let gateway = Some(gateway);
            let mut fake = Fake {
                looks: vec![Ok(status(
                    vec![Iface { gateway, ..net0() }],
                    FileState::Same,
                ))],
                ..Fake::default()
            };
            assert!(run_ifconfig(&ifconfig(line).unwrap(), &mut fake).is_err());
            assert_eq!(fake.calls, ["status"], "{line}");
        }
    }

    /// With no gateway to keep there is nothing to reach, and nothing else can be: it says so.
    #[test]
    fn inet_without_a_gateway_says_so() {
        let alone = Iface {
            gateway: None,
            ..net0()
        };
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), alone], FileState::Same))],
            ..Fake::default()
        };
        let asked = ifconfig("net0 inet 192.168.1.5/24").unwrap();
        let text = run_ifconfig(&asked, &mut fake).unwrap();
        assert_eq!(
            text.lines().last(),
            Some(
                "net0 has no gateway: only 192.168.1.0/24 can be reached; use net static net0 \
                 192.168.1.5/24 gateway G [dns D...] to set one"
            )
        );
        assert_eq!(fake.calls.len(), 5, "{:?}", fake.calls);

        // No advice that `net static` would refuse.
        let asked = ifconfig("net0 inet 192.168.1.5/32").unwrap();
        let text = run_ifconfig(&asked, &mut fake).unwrap();
        assert_eq!(
            text.lines().last(),
            Some("net0 has no gateway, and a /32 can have none: no other machine can be reached")
        );
    }

    /// `netd` renews only what was not taken down, so then it is the link; what is set on an
    /// interface that is not up may also wait for `net up`.
    #[test]
    fn a_change_without_a_link_says_so() {
        let on_net0 = |setting| Change::Configure {
            iface: "net0".into(),
            setting,
        };
        let renew = Change::Renew {
            iface: "net0".into(),
        };
        let fixed = on_net0(Setting::Static {
            addr: [10, 0, 2, 20],
            prefix: 24,
            gateway: None,
            dns: vec![],
        });
        const LINK: &str = "net0 is set up, but it has no link, or its driver is starting again\n";
        const EITHER: &str = "net0 is set, but it has no link or was taken down; if it was taken \
                              down, net up net0 brings it up again\n";
        const DOWN: &str = "net0 is set, but it was taken down; net up net0 brings it up again\n";
        for (change, says) in [
            (&renew, LINK),
            (&on_net0(Setting::Dhcp), EITHER),
            (&fixed, DOWN),
            (&on_net0(Setting::Down), ""),
            (&Change::Save, ""),
        ] {
            let mut fake = Fake {
                looks: vec![Ok(status(vec![lo(), net0_down()], FileState::Same))],
                ..Fake::default()
            };
            assert_eq!(
                run(change, &mut fake).1,
                format!("net0  down  52:54:00:12:34:56\n{says}settings: same as /etc/net.conf\n"),
                "{change:?}"
            );
        }
    }

    /// The cable is out, or the driver starts again: `netd` still shows what it would use, and
    /// takes a change. That there is no link is said.
    #[test]
    fn inet_without_a_link_keeps_what_is_shown() {
        let unplugged = Iface {
            up: false,
            ..net0()
        };
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), unplugged], FileState::Same))],
            ..Fake::default()
        };
        let asked = ifconfig("net0 inet 10.0.2.20/24").unwrap();
        assert_eq!(
            run_ifconfig(&asked, &mut fake),
            Ok("net0  down  52:54:00:12:34:56\n\
                 net0 is set up, but it has no link, or its driver is starting again\n\
                 settings: same as /etc/net.conf\n"
                .into())
        );
        assert!(fake.calls[3].contains("gateway: Some([10, 0, 2, 2])"));
    }

    /// `netd` took `up` and has `net0`, which is not up all the same: only its link can be
    /// missing. That is waited for a moment, not as long as a `netd` that starts again.
    #[test]
    fn up_without_a_link_says_so() {
        let unplugged = Ok(status(vec![lo(), net0_down()], FileState::Same));
        let mut fake = Fake {
            looks: vec![unplugged.clone()],
            patience: 5,
            link_patience: 2,
            ..Fake::default()
        };
        assert_eq!(
            run(&up("net0"), &mut fake),
            (
                0,
                "net0  down  52:54:00:12:34:56\n\
                 net0 is set up, but it has no link, or its driver is starting again\n\
                 settings: same as /etc/net.conf\n"
                    .into()
            )
        );
        assert_eq!(fake.waits, [Awaited::Link; 2]);

        // The driver is back.
        let mut fake = Fake {
            looks: vec![unplugged, Ok(status(vec![lo(), net0()], FileState::Same))],
            link_patience: 2,
            ..Fake::default()
        };
        let text = run(&up("net0"), &mut fake).1;
        assert!(text.starts_with("net0  up  "), "{text}");
        assert!(!text.contains("no link"), "{text}");
    }

    /// Plan decision 7: `Status` shows no gateway of a down interface, so none could be kept.
    #[test]
    fn inet_on_a_down_interface_is_refused() {
        let asked = ifconfig("net0 inet 10.0.2.20/24").unwrap();
        for (interfaces, why) in [
            (
                vec![lo(), net0_down()],
                "net0 is down or has no link; bring it up first or use net static",
            ),
            (
                vec![lo()],
                "no interface net0: no network device, or it is still starting",
            ),
        ] {
            let mut fake = Fake {
                looks: vec![Ok(status(interfaces, FileState::Same))],
                ..Fake::default()
            };
            assert_eq!(run_ifconfig(&asked, &mut fake), Err(why.into()));
            assert_eq!(fake.calls, ["status"]);
        }
    }

    #[test]
    fn ifconfig_shows_what_is_asked() {
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), net0()], FileState::Same))],
            ..Fake::default()
        };
        let every = show_ifconfig(&net0()) + &show_ifconfig(&lo());
        assert_eq!(run_ifconfig(&Ifconfig::ShowAll, &mut fake), Ok(every));
        for (name, shown) in [
            ("lo", Ok(show_ifconfig(&lo()))),
            (
                "net7",
                Err("no interface net7: no network device, or it is still starting".into()),
            ),
        ] {
            assert_eq!(run_ifconfig(&Ifconfig::Show(name.into()), &mut fake), shown);
        }
        // Looking asks for no grant.
        assert_eq!(fake.calls, ["status"; 3]);
    }
}
