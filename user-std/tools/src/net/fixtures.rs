//! What the tests of several parts share: interfaces as `netd` gives them, and `ifconfig`'s
//! command line.

use sumi_net::{FileState, Iface, Ipv4, Setting, StatusReply};

use super::parse::{Change, Ifconfig, parse_ifconfig};

pub(super) const DNS: Ipv4 = [10, 0, 2, 3];
pub(super) const GATEWAY: Ipv4 = [10, 0, 2, 2];

/// `lo` as `netd` gives it (first in its list, with a made-up Ethernet address).
pub(super) fn lo() -> Iface {
    Iface {
        name: "lo".into(),
        mac: [2, 0, 0, 0, 0, 1],
        up: true,
        addr: Some(([127, 0, 0, 1], 8)),
        gateway: None,
        dns: Vec::new(),
        dhcp: false,
        lease_s: 0,
        rx_frames: 0,
        tx_frames: 0,
        rx_dropped: 0,
        driver_restarts: 0,
    }
}

pub(super) fn net0() -> Iface {
    Iface {
        name: "net0".into(),
        mac: [0x52, 0x54, 0, 0x12, 0x34, 0x56],
        addr: Some(([10, 0, 2, 15], 24)),
        gateway: Some(GATEWAY),
        dns: vec![DNS],
        dhcp: true,
        lease_s: 86400,
        rx_frames: 120,
        tx_frames: 98,
        ..lo()
    }
}

/// `net0` taken down, as `netd` shows it: nothing applied.
pub(super) fn net0_down() -> Iface {
    Iface {
        up: false,
        addr: None,
        gateway: None,
        dns: Vec::new(),
        dhcp: false,
        lease_s: 0,
        ..net0()
    }
}

pub(super) fn status(interfaces: Vec<Iface>, file: FileState) -> StatusReply {
    StatusReply {
        interfaces,
        file,
        answer_ping: true,
    }
}

pub(super) fn up(iface: &str) -> Change {
    Change::Configure {
        iface: iface.into(),
        setting: Setting::Up,
    }
}

/// `ifconfig` with this command line, as the tool reads it.
pub(super) fn ifconfig(line: &str) -> Result<Ifconfig, String> {
    let words = line.split_whitespace().map(str::to_owned);
    match crate::specs::IFCONFIG.parse(words) {
        Ok(args) => parse_ifconfig(&args),
        Err(sumi_args::Usage::Error(why)) => Err(why),
        Err(sumi_args::Usage::Help) => Err("help".into()),
    }
}
