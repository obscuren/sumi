//! ARP frames over Ethernet for IPv4 (RFC 826): a request, and a reply's parse. The milestone 1
//! boot check uses them to talk to QEMU's slirp router without a network stack.

use crate::Mac;

/// EtherType ARP, hardware type Ethernet, protocol IPv4, operations request and reply.
const ETHERTYPE_ARP: u16 = 0x0806;
const HTYPE_ETHERNET: u16 = 1;
const PTYPE_IPV4: u16 = 0x0800;
const OP_REQUEST: u16 = 1;
const OP_REPLY: u16 = 2;

/// An ARP request frame: who has `target_ip`? Tell `src_ip` at `src_mac`. Broadcast.
pub fn request(src_mac: Mac, src_ip: [u8; 4], target_ip: [u8; 4]) -> [u8; 42] {
    let mut f = [0u8; 42];
    f[0..6].copy_from_slice(&[0xff; 6]);
    f[6..12].copy_from_slice(&src_mac.0);
    f[12..14].copy_from_slice(&ETHERTYPE_ARP.to_be_bytes());
    f[14..16].copy_from_slice(&HTYPE_ETHERNET.to_be_bytes());
    f[16..18].copy_from_slice(&PTYPE_IPV4.to_be_bytes());
    f[18] = 6;
    f[19] = 4;
    f[20..22].copy_from_slice(&OP_REQUEST.to_be_bytes());
    f[22..28].copy_from_slice(&src_mac.0);
    f[28..32].copy_from_slice(&src_ip);
    // Target hardware address unknown: zeros.
    f[38..42].copy_from_slice(&target_ip);
    f
}

/// The sender's address and IP of an ARP reply for IPv4 over Ethernet, or `None` for anything
/// else (another EtherType, hardware or protocol, a request, a frame too short).
pub fn parse_reply(frame: &[u8]) -> Option<(Mac, [u8; 4])> {
    if frame.len() < 42 {
        return None;
    }
    let be16 = |at: usize| u16::from_be_bytes([frame[at], frame[at + 1]]);
    if be16(12) != ETHERTYPE_ARP
        || be16(14) != HTYPE_ETHERNET
        || be16(16) != PTYPE_IPV4
        || frame[18] != 6
        || frame[19] != 4
        || be16(20) != OP_REPLY
    {
        return None;
    }
    let mut mac = [0; 6];
    mac.copy_from_slice(&frame[22..28]);
    let mut ip = [0; 4];
    ip.copy_from_slice(&frame[28..32]);
    Some((Mac(mac), ip))
}
