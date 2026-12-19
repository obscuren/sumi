//! The guest's network card (phase 11 networking spec §6): QEMU's user-mode networking
//! ("slirp": a NAT router at 10.0.2.2, DHCP, a DNS forwarder at 10.0.2.3, the guest at
//! 10.0.2.15) behind a modern virtio-net card. No root and no host setup.

/// How much of the host's network the guest reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetProfile {
    /// Automated checks and SDK sessions: `restrict=on`, so the guest reaches only QEMU's own
    /// router (ARP, DHCP, DNS forwarding) and the forwards a test sets, never the real network.
    Check,
    /// `cargo xtask run`: full outgoing access through the NAT.
    Run,
}

/// The QEMU arguments for the card: one user-mode backend and one virtio-net card at 00:07.0,
/// without the legacy interface (modern virtio only, as the disk). QEMU gives the one card
/// its default address, 52:54:00:12:34:56.
pub fn args(profile: NetProfile) -> [String; 4] {
    let backend = match profile {
        NetProfile::Check => "user,id=net0,restrict=on",
        NetProfile::Run => "user,id=net0",
    };
    [
        "-netdev".into(),
        backend.into(),
        "-device".into(),
        "virtio-net-pci,netdev=net0,disable-legacy=on,addr=0x7".into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_args_by_profile() {
        let check = args(NetProfile::Check);
        let run = args(NetProfile::Run);
        assert!(check[1].contains("restrict=on"));
        assert!(!run[1].contains("restrict"));
        for a in [&check, &run] {
            assert_eq!(a[0], "-netdev");
            assert_eq!(a[2], "-device");
            assert!(a[3].contains("addr=0x7"));
            assert!(a[3].contains("disable-legacy=on"));
            assert!(a[3].starts_with("virtio-net-pci,netdev=net0"));
            assert!(a[1].starts_with("user,id=net0"));
        }
    }
}
