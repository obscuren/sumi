//! Reading and writing the frames `netd` handles itself (invariant NET11): ARP, the addresses
//! and ports of an IPv4 packet, and the network's broadcast address. Bytes only.

use crate::Ipv4;

/// An Ethernet address.
pub type Mac = [u8; 6];

/// Every machine on the network.
pub const EVERYONE: Mac = [0xff; 6];
/// The broadcast address of whatever network a packet is on.
const ALL_ONES: Ipv4 = [0xff; 4];

const ETHERTYPE_AT: usize = 12;
const IPV4: [u8; 2] = [0x08, 0x00];
const ARP: [u8; 2] = [0x08, 0x06];
/// Where a frame's payload starts.
const BODY: usize = 14;
/// ARP for IPv4 over Ethernet: the hardware and protocol types and the two address lengths.
const ARP_KIND: [u8; 6] = [0, 1, 0x08, 0x00, 6, 4];
const ARP_LEN: usize = BODY + 28;

const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;

fn bytes<const N: usize>(frame: &[u8], at: usize) -> Option<[u8; N]> {
    frame.get(at..at + N)?.try_into().ok()
}

fn is_unicast(mac: Mac) -> bool {
    mac[0] & 1 == 0 && mac != [0; 6]
}

/// Whether `mac` can be another machine's address: one machine's, and not `own`.
pub fn machine(mac: Mac, own: Mac) -> bool {
    is_unicast(mac) && mac != own
}

/// Whether `frame` is ARP, of any kind.
pub fn is_arp(frame: &[u8]) -> bool {
    bytes(frame, ETHERTYPE_AT) == Some(ARP)
}

/// Whether `frame` is an IPv4 packet's.
pub fn is_ipv4(frame: &[u8]) -> bool {
    bytes(frame, ETHERTYPE_AT) == Some(IPV4)
}

/// An ARP message for IPv4 over Ethernet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arp {
    /// A request for `to`'s address; otherwise an answer to it.
    pub request: bool,
    /// Who sends it.
    pub mac: Mac,
    pub from: Ipv4,
    pub to: Ipv4,
}

impl Arp {
    /// The ARP message in `frame`, if it is a request or a reply for IPv4 over Ethernet.
    pub fn read(frame: &[u8]) -> Option<Arp> {
        if !is_arp(frame) || bytes(frame, BODY) != Some(ARP_KIND) {
            return None;
        }
        let request = match bytes(frame, BODY + 6)? {
            [0, 1] => true,
            [0, 2] => false,
            _ => return None,
        };
        Some(Arp {
            request,
            mac: bytes(frame, BODY + 8)?,
            from: bytes(frame, BODY + 14)?,
            to: bytes(frame, BODY + 24)?,
        })
    }

    /// The frame that carries it to `target`, or to [`EVERYONE`].
    pub fn frame(&self, target: Mac) -> Vec<u8> {
        let mut f = Vec::with_capacity(ARP_LEN);
        f.extend(target);
        f.extend(self.mac);
        f.extend(ARP);
        f.extend(ARP_KIND);
        f.extend([0, if self.request { 1 } else { 2 }]);
        f.extend(self.mac);
        f.extend(self.from);
        // A request does not know the address it asks for.
        f.extend(if target == EVERYONE { [0; 6] } else { target });
        f.extend(self.to);
        f
    }
}

/// The source and destination addresses of the IPv4 packet in `frame`.
pub fn addresses(frame: &[u8]) -> Option<(Ipv4, Ipv4)> {
    if !is_ipv4(frame) {
        return None;
    }
    Some((bytes(frame, BODY + 12)?, bytes(frame, BODY + 16)?))
}

/// What tells whose an outgoing packet is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Tcp {
        port: u16,
        peer: (Ipv4, u16),
    },
    Udp {
        port: u16,
        peer: (Ipv4, u16),
    },
    /// An echo request, by its identifier.
    Echo {
        ident: u16,
    },
    /// Any other packet: an answer smoltcp makes itself.
    Other,
}

/// The [`Flow`] of the IPv4 packet in `frame`.
pub fn flow(frame: &[u8]) -> Flow {
    let read = || {
        let (_, dst) = addresses(frame)?;
        let body = BODY + usize::from(frame[BODY] & 0x0f) * 4;
        let word = |at| bytes(frame, body + at).map(u16::from_be_bytes);
        Some(match frame[BODY + 9] {
            TCP => Flow::Tcp {
                port: word(0)?,
                peer: (dst, word(2)?),
            },
            UDP => Flow::Udp {
                port: word(0)?,
                peer: (dst, word(2)?),
            },
            ICMP if *frame.get(body)? == 8 => Flow::Echo { ident: word(4)? },
            _ => Flow::Other,
        })
    };
    read().unwrap_or(Flow::Other)
}

/// Changes the destination of the IPv4 packet in `frame` from its network's broadcast address
/// to 255.255.255.255, which every interface knows. The checksums are adjusted, not computed
/// again, so a packet that was damaged on its way still is.
pub fn to_all_ones(frame: &mut [u8]) {
    let Some((_, old)) = addresses(frame) else {
        return;
    };
    let body = BODY + usize::from(frame[BODY] & 0x0f) * 4;
    frame[BODY + 16..BODY + 20].copy_from_slice(&ALL_ONES);
    adjust(frame, BODY + 10, old);
    // Only a packet's first fragment has the UDP header.
    let first = frame[BODY + 6] & 0x1f == 0 && frame[BODY + 7] == 0;
    let sum_at = body + 6;
    if frame[BODY + 9] != UDP || !first || frame.len() < sum_at + 2 {
        return;
    }
    // In UDP a checksum of 0 says there is none, so a sum of 0 is sent as all ones.
    if frame[sum_at..sum_at + 2] != [0, 0] {
        adjust(frame, sum_at, old);
        if frame[sum_at..sum_at + 2] == [0, 0] {
            frame[sum_at..sum_at + 2].fill(0xff);
        }
    }
}

/// Adjusts the checksum at `at` for `old` having become [`ALL_ONES`] (RFC 1624, equation 3).
fn adjust(frame: &mut [u8], at: usize, old: Ipv4) {
    let word = |hi: u8, lo: u8| u32::from(u16::from_be_bytes([hi, lo]));
    let mut sum = 0xffff - word(frame[at], frame[at + 1]);
    sum += 0xffff - word(old[0], old[1]) + 0xffff;
    sum += 0xffff - word(old[2], old[3]) + 0xffff;
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    let sum = 0xffff - sum as u16;
    frame[at..at + 2].copy_from_slice(&sum.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const US: Mac = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
    const THEM: Mac = [0x52, 0x54, 0, 0, 0, 2];

    /// An IPv4 frame from 10.0.2.2 with `ihl` header words, its header checksum right.
    fn ipv4(proto: u8, dst: Ipv4, ihl: u8, body: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; BODY + usize::from(ihl) * 4];
        f[12..14].copy_from_slice(&IPV4);
        f[BODY] = 0x40 | ihl;
        let len = (usize::from(ihl) * 4 + body.len()) as u16;
        f[BODY + 2..BODY + 4].copy_from_slice(&len.to_be_bytes());
        f[BODY + 8] = 64;
        f[BODY + 9] = proto;
        f[BODY + 12..BODY + 16].copy_from_slice(&[10, 0, 2, 2]);
        f[BODY + 16..BODY + 20].copy_from_slice(&dst);
        let sum = !add(0, &f[BODY..]);
        f[BODY + 10..BODY + 12].copy_from_slice(&sum.to_be_bytes());
        f.extend(body);
        f
    }

    /// The ones' complement sum of `bytes` on top of `sum`.
    fn add(sum: u16, bytes: &[u8]) -> u16 {
        let words = bytes.chunks(2);
        let mut sum = words.fold(u32::from(sum), |s, w| {
            s + u32::from(u16::from_be_bytes([w[0], w.get(1).copied().unwrap_or(0)]))
        });
        while sum > 0xffff {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        sum as u16
    }

    /// The sum a UDP packet's receiver makes: all ones if the checksum is right.
    fn udp_sum(f: &[u8]) -> u16 {
        let udp = &f[BODY + 20..];
        let len = (udp.len() as u16).to_be_bytes();
        let sum = add(0, &f[BODY + 12..BODY + 20]);
        add(add(add(sum, &[0, UDP]), &len), udp)
    }

    fn with_udp_sum(mut f: Vec<u8>) -> Vec<u8> {
        let sum = !udp_sum(&f);
        let sum = if sum == 0 { 0xffff } else { sum };
        f[BODY + 26..BODY + 28].copy_from_slice(&sum.to_be_bytes());
        f
    }

    #[test]
    fn arp_reads_what_it_writes() {
        for request in [true, false] {
            let arp = Arp {
                request,
                mac: THEM,
                from: [10, 0, 2, 2],
                to: [10, 0, 2, 15],
            };
            let f = arp.frame(US);
            assert_eq!(f.len(), 42);
            assert_eq!((&f[..6], &f[6..12]), (&US[..], &THEM[..]));
            assert_eq!(Arp::read(&f), Some(arp));
            for n in 0..f.len() {
                assert_eq!(Arp::read(&f[..n]), None, "{n}");
            }
            // Another ethertype, hardware, protocol, address length or operation.
            for at in [13, 15, 16, 18, 19, 20, 21] {
                let mut f = f.clone();
                f[at] ^= 0x40;
                assert_eq!(Arp::read(&f), None, "{at}");
            }
        }
    }

    #[test]
    fn only_one_machines_address_is_a_machine() {
        assert!(machine(THEM, US));
        for mac in [US, EVERYONE, [0; 6], [1, 0, 0x5e, 0, 0, 1]] {
            assert!(!machine(mac, US), "{mac:?}");
        }
    }

    #[test]
    fn flows_are_read_past_ip_options() {
        let dst = [10, 0, 2, 9];
        for ihl in [5, 6, 15] {
            let ports = [0x12, 0x34, 0, 80, 0, 0, 0, 0];
            let (port, peer) = (0x1234, (dst, 80));
            assert_eq!(flow(&ipv4(6, dst, ihl, &ports)), Flow::Tcp { port, peer });
            assert_eq!(flow(&ipv4(17, dst, ihl, &ports)), Flow::Udp { port, peer });
            let echo = [8, 0, 0, 0, 0x12, 0x34, 0, 1];
            assert_eq!(flow(&ipv4(1, dst, ihl, &echo)), Flow::Echo { ident: port });
            assert_eq!(flow(&ipv4(1, dst, ihl, &[0; 8])), Flow::Other, "a reply");
            for proto in [1, 6, 17] {
                assert_eq!(flow(&ipv4(proto, dst, ihl, &[])), Flow::Other);
            }
        }
        assert_eq!(flow(&[0; 20]), Flow::Other);
    }

    /// The header and UDP checksums stay right, whatever they were made of.
    #[test]
    fn all_ones_keeps_checksums_right() {
        for old in [[10, 0, 2, 255], [10, 255, 255, 255], [192, 168, 1, 7]] {
            for n in 0..2_000u16 {
                let [hi, lo] = n.wrapping_mul(37).to_be_bytes();
                let body = [0, 9, 0x14, 0xe9, 0, 10, 0, 0, hi, lo];
                let mut f = with_udp_sum(ipv4(17, old, 5, &body));
                assert_eq!(udp_sum(&f), 0xffff);
                to_all_ones(&mut f);
                assert_eq!(f[30..34], [255; 4]);
                assert_eq!(add(0, &f[BODY..BODY + 20]), 0xffff, "{old:?} {n}");
                assert_eq!(udp_sum(&f), 0xffff, "{old:?} {n}");
                assert_ne!(f[40..42], [0, 0]);
            }
        }
    }

    /// No checksum stays none; one that comes out as 0 is sent as all ones; a wrong one stays
    /// wrong; and a later fragment, another protocol and a short packet have none to adjust.
    #[test]
    fn all_ones_touches_only_a_udp_checksum() {
        let old = [10, 0, 2, 255];
        let mut f = ipv4(17, old, 5, &[0, 9, 0x14, 0xe9, 0, 8, 0, 0]);
        to_all_ones(&mut f);
        assert_eq!(f[40..42], [0, 0]);

        let mut zero = 0;
        for n in 0..=u16::MAX {
            let [hi, lo] = n.to_be_bytes();
            let body = [0, 9, 0x14, 0xe9, 0, 10, 0, 0, hi, lo];
            let mut f = with_udp_sum(ipv4(17, old, 5, &body));
            to_all_ones(&mut f);
            zero += u32::from(f[40..42] == [0xff, 0xff]);
            assert_eq!(udp_sum(&f), 0xffff);
        }
        assert!(zero > 0, "some sum comes out as 0");

        let mut f = with_udp_sum(ipv4(17, old, 5, &[0, 9, 0x14, 0xe9, 0, 10, 0, 0, 1, 2]));
        f[43] ^= 1;
        to_all_ones(&mut f);
        assert_ne!(udp_sum(&f), 0xffff);

        let body = [1, 2, 3, 4, 5, 6, 7, 8, 9];
        for (proto, offset, len) in [
            (17, [0, 1], 9),
            (17, [0x20, 1], 9),
            (6, [0, 0], 9),
            (17, [0, 0], 7),
        ] {
            let mut f = ipv4(proto, old, 5, &body[..len]);
            f[20..22].copy_from_slice(&offset);
            to_all_ones(&mut f);
            assert_eq!(f[34..], body[..len]);
        }
        // The first of several fragments has the header.
        let mut f = ipv4(17, old, 5, &body);
        f[20] = 0x20;
        to_all_ones(&mut f);
        assert_ne!(f[34..], body);
    }
}
