//! What a `Configure` does (phase 11 spec §5.4, §5.6), once the connection it came on may send
//! it for that interface ([`crate::conns`]: `/admin/net`, or a configure grant for it).
//!
//! - `Dhcp`: `net0` moves to plain DHCP and asks again. If it already uses DHCP with no DNS
//!   servers set by hand this is nothing: no file is written and the lease (or a written
//!   fallback) is kept. On `dhcp dns D …` the line's servers are dropped (`Dhcp` carries
//!   none; milestone 3 Task 5) and DHCP asked again, a written fallback kept.
//! - `Static`: the address and gateway must be a host's and each DNS server a host's or on
//!   loopback (`conf`'s rules); anything else is `INVALID` and changes nothing.
//! - `Up` and `Down`: [`Stack::set_down`], and `net0`'s line is marked `down` or not
//!   ([`NetConf::set_down`]), so a restart starts it as it was left. Taking it down when it
//!   is down (or up when up) is nothing and writes no file.
//!
//! Each change to the settings `netd` read from `/etc/net.conf` is saved first: the file's new
//! text ([`NetConf::text`]) goes to the caller's `save` ([`crate::conf::save`] in the
//! program), so the change lasts across restarts (spec §5.6). **A change that cannot be saved
//! is not made**: `save`'s status is the answer, and the interface and the settings stay as
//! they were, so an `OK` always means the change is in the file. `lo` is fixed (`INVALID`);
//! any other name is no interface (`NOT_FOUND`).
//!
//! A `netd` that started without a device answers `Configure { net0, Up }` by starting again
//! (exit code 7, `main.rs`), with `net0`'s `down` mark taken off first
//! ([`up_without_device`]) so that the next start brings it up as asked.

use sumi_abi::Error;
use sumi_proto::net::{Configure, Setting};
use sumi_proto::{NOT_FOUND, Status, from_error};

use crate::conf::{IfaceConf, NetConf, Static, dns_address, host_address};
use crate::iface::{LO, NET0, Stack};

/// Carries out `c` on `stack` at `now`, and records it in `conf`, once `save` took the file's
/// new text (module docs). Returns that text when the setting to write changed; a failed
/// `save` is its status, and nothing changed.
pub fn apply(
    stack: &mut Stack,
    conf: &mut NetConf,
    c: &Configure,
    now: u64,
    save: impl FnOnce(&str) -> Result<(), Status>,
) -> Result<Option<String>, Status> {
    if c.iface == LO {
        return Err(from_error(Error::Invalid));
    }
    if c.iface != NET0 {
        return Err(NOT_FOUND);
    }
    let new = match &c.setting {
        Setting::Up | Setting::Down => {
            let down = matches!(c.setting, Setting::Down);
            if stack.is_down() == down && conf.is_down(NET0) == down {
                return Ok(None);
            }
            let mut next = conf.clone();
            next.set_down(NET0, down);
            let text = next.text();
            save(&text)?;
            *conf = next;
            stack.set_down(down, now);
            return Ok(Some(text));
        }
        Setting::Dhcp => match stack.net0_conf() {
            IfaceConf::Dhcp { dns, .. } if dns.is_empty() => return Ok(None),
            IfaceConf::Dhcp { fallback, .. } => IfaceConf::Dhcp {
                dns: Vec::new(),
                fallback: fallback.clone(),
            },
            IfaceConf::Static(_) => IfaceConf::Dhcp {
                dns: Vec::new(),
                fallback: None,
            },
        },
        Setting::Static {
            addr,
            prefix,
            gateway,
            dns,
        } => {
            let ok = host_address(*addr)
                && *prefix <= 32
                && gateway.is_none_or(host_address)
                && dns.len() <= crate::conf::DNS_MAX
                && dns.iter().all(|&d| dns_address(d));
            if !ok {
                return Err(from_error(Error::Invalid));
            }
            IfaceConf::Static(Static {
                addr: *addr,
                prefix: *prefix,
                gateway: *gateway,
                dns: dns.clone(),
            })
        }
    };
    let mut next = conf.clone();
    next.set(NET0, new.clone());
    let text = next.text();
    save(&text)?;
    *conf = next;
    stack.reconfigure(new, now);
    Ok(Some(text))
}

/// `Configure { net0, Up }` on a `netd` that started without a device (module docs): `net0`'s
/// `down` mark is taken off and the file saved, if it was marked. `Ok` (with the text written,
/// if any) means `netd` starts again now; a failed `save` is its status, the mark kept, and
/// `netd` goes on.
pub fn up_without_device(
    conf: &mut NetConf,
    save: impl FnOnce(&str) -> Result<(), Status>,
) -> Result<Option<String>, Status> {
    if !conf.is_down(NET0) {
        return Ok(None);
    }
    let mut next = conf.clone();
    next.set_down(NET0, false);
    let text = next.text();
    save(&text)?;
    *conf = next;
    Ok(Some(text))
}
