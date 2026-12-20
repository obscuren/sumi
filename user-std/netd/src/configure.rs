//! What a `Configure` does (phase 11 spec §5.4, §5.6), once the connection it came on may send
//! it for that interface ([`crate::conns`]: `/admin/net`, or a configure grant for it).
//!
//! - `Dhcp`: `net0` moves to DHCP and asks again. If it already uses DHCP this is nothing:
//!   no file is written and the lease (or a written fallback) is kept.
//! - `Static`: the address and gateway must be a host's and each DNS server a host's or on
//!   loopback (`conf`'s rules); anything else is `INVALID` and changes nothing.
//! - `Up` and `Down`: [`Stack::set_down`], and `net0`'s line is marked `down` or not
//!   ([`NetConf::set_down`]), so a restart starts it as it was left. Taking it down when it
//!   is down (or up when up) is nothing and writes no file.
//!
//! Each change to the settings `netd` read from `/etc/net.conf` returns the file's new text
//! ([`NetConf::text`]) for the program to save ([`crate::conf::save`]), so the change lasts
//! across restarts (spec §5.6). `lo` is fixed (`INVALID`); any other name is no interface
//! (`NOT_FOUND`).

use sumi_abi::Error;
use sumi_proto::net::{Configure, Setting};
use sumi_proto::{NOT_FOUND, Status, from_error};

use crate::conf::{IfaceConf, NetConf, Static, dns_address, host_address};
use crate::iface::{LO, NET0, Stack};

/// Carries out `c` on `stack` at `now`, and records it in `conf`. Returns the file's new
/// text when the setting to write changed (module docs).
pub fn apply(
    stack: &mut Stack,
    conf: &mut NetConf,
    c: &Configure,
    now: u64,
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
            stack.set_down(down, now);
            conf.set_down(NET0, down);
            return Ok(Some(conf.text()));
        }
        Setting::Dhcp => match stack.net0_conf() {
            IfaceConf::Dhcp { .. } => return Ok(None),
            IfaceConf::Static(_) => IfaceConf::Dhcp { fallback: None },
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
    conf.set(NET0, new.clone());
    stack.reconfigure(new, now);
    Ok(Some(conf.text()))
}
