//! The DNS message format (RFC 1035 §4), as much as `dnsd` needs: the query it sends, and the
//! checks a reply passes before any of it is used (invariant NET9; milestone 3 plan,
//! decisions 5 and 7).
//!
//! A reply is this query's only if its id, `QR` bit, opcode and its one question (the asked
//! name in any case, type A, class IN) match; otherwise it is [`Rejected`]. Every record of
//! every section is walked and must fit the message: a count that overruns it, a label kind
//! other than a length or a pointer, a compression pointer that does not point to an earlier
//! offset, more than [`JUMPS_MAX`] jumps in a name, or a name over [`WIRE_NAME_MAX`] bytes is
//! [`Rejected::Malformed`]. Nothing is indexed without a bounds check, so no input panics.
//!
//! Addresses come only from the answer section's A records (class IN) owned by the asked name
//! or a name its CNAME chain reaches within [`CNAME_STEPS_MAX`] steps; the authority and
//! additional sections, and answer records for any other name, are never used. `dnsd` asks
//! for recursion, so a server chases CNAMEs itself: a `NOERROR` reply with no A record for the
//! name or its chain (a CNAME to a name with no IPv4 address, say) is a real no-data answer
//! (RFC 2308 §2.2), [`Answer::NoSuchName`], as is a name error. A chain longer than
//! [`CNAME_STEPS_MAX`], or a loop, is [`Answer::Failed`].

use crate::Ipv4;

/// The DNS server port.
pub const PORT: u16 = 53;
/// The fixed header's length.
pub const HEADER_LEN: usize = 12;
/// The longest name on the wire, its length bytes and final zero included.
pub const WIRE_NAME_MAX: usize = 255;
/// The most compression pointers followed in one name.
pub const JUMPS_MAX: usize = 32;
/// The most CNAME steps followed inside one reply.
pub const CNAME_STEPS_MAX: usize = 8;
/// The most addresses taken from one reply (`sumi_proto::dns::ADDRS_MAX`).
pub const ADDRS_MAX: usize = sumi_proto::dns::ADDRS_MAX;

const TYPE_A: u16 = 1;
const TYPE_CNAME: u16 = 5;
const CLASS_IN: u16 = 1;

const FLAG_QR: u16 = 0x8000;
const FLAG_TC: u16 = 0x0200;
const FLAG_RD: u16 = 0x0100;
const RCODE_NAME_ERROR: u16 = 3;

/// What a reply to this query says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// 1 to [`ADDRS_MAX`] addresses; `ttl_s` the least TTL of the records used (not yet
    /// clamped: the resolver and the cache clamp it).
    Found { addrs: Vec<Ipv4>, ttl_s: u32 },
    /// A name error (`RCODE` 3), or `NOERROR` with no A record for the name or its chain
    /// (no data, RFC 2308 §2.2): kept as a negative answer for
    /// [`NEGATIVE_TTL_S`](crate::cache::NEGATIVE_TTL_S).
    NoSuchName,
    /// Truncated (`TC`), any other server error, or a CNAME chain longer than
    /// [`CNAME_STEPS_MAX`] (a loop is one): try the next server; nothing is cached.
    Failed,
}

/// Why a reply is not this query's: dropped, counted, never used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// Another id.
    WrongId,
    /// `QR` unset, or an opcode other than a standard query.
    NotReply,
    /// Not exactly one question, or not the asked name, type A, class IN.
    WrongQuestion,
    /// Does not fit its own counts, or breaks a bound on names or pointers.
    Malformed,
}

/// The query for `name`'s A records with `id`: one question, class IN, `RD` set. `name` is
/// normalized ([`crate::name::normalize`]), so it fits.
pub fn query(id: u16, name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + name.len() + 6);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&FLAG_RD.to_be_bytes());
    // QDCOUNT 1, the other counts 0.
    out.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&wire_name(name));
    out.extend_from_slice(&TYPE_A.to_be_bytes());
    out.extend_from_slice(&CLASS_IN.to_be_bytes());
    out
}

/// What `reply` says to the query for `name` with `id`, or why it is not that query's reply.
pub fn answer(reply: &[u8], id: u16, name: &str) -> Result<Answer, Rejected> {
    if reply.len() < HEADER_LEN {
        return Err(Rejected::Malformed);
    }
    if be16(reply, 0)? != id {
        return Err(Rejected::WrongId);
    }
    let flags = be16(reply, 2)?;
    if flags & FLAG_QR == 0 || (flags >> 11) & 0xF != 0 {
        return Err(Rejected::NotReply);
    }
    let qdcount = be16(reply, 4)?;
    let counts = [be16(reply, 6)?, be16(reply, 8)?, be16(reply, 10)?];
    if qdcount != 1 {
        return Err(Rejected::WrongQuestion);
    }
    let (qname, mut pos) = read_name(reply, HEADER_LEN)?;
    let qtype = be16(reply, pos)?;
    let qclass = be16(reply, pos + 2)?;
    pos += 4;
    let asked = wire_name(name);
    if qname != asked || qtype != TYPE_A || qclass != CLASS_IN {
        return Err(Rejected::WrongQuestion);
    }
    if flags & FLAG_TC != 0 {
        return Ok(Answer::Failed);
    }

    // Walk every record of the three sections; keep the answer section's A and CNAME
    // records of class IN.
    let mut addrs_of: Vec<(Vec<u8>, u32, Ipv4)> = Vec::new();
    let mut cnames: Vec<(Vec<u8>, u32, Vec<u8>)> = Vec::new();
    let total = counts.iter().map(|&c| usize::from(c)).sum::<usize>();
    let answers = usize::from(counts[0]);
    for i in 0..total {
        let (owner, at) = read_name(reply, pos)?;
        let rtype = be16(reply, at)?;
        let class = be16(reply, at + 2)?;
        let ttl = be32(reply, at + 4)?;
        let rdlen = usize::from(be16(reply, at + 8)?);
        let rdata_at = at + 10;
        let end = rdata_at.checked_add(rdlen).ok_or(Rejected::Malformed)?;
        let rdata = reply.get(rdata_at..end).ok_or(Rejected::Malformed)?;
        // RFC 2181 §8: a TTL with the top bit set is read as 0.
        let ttl = if ttl & 0x8000_0000 != 0 { 0 } else { ttl };
        if i < answers && class == CLASS_IN {
            match rtype {
                TYPE_A => {
                    let addr: Ipv4 = rdata.try_into().map_err(|_| Rejected::Malformed)?;
                    addrs_of.push((owner, ttl, addr));
                }
                TYPE_CNAME => {
                    let (target, after) = read_name(reply, rdata_at)?;
                    if after != end {
                        return Err(Rejected::Malformed);
                    }
                    cnames.push((owner, ttl, target));
                }
                _ => {}
            }
        }
        pos = end;
    }

    match flags & 0xF {
        0 => {}
        RCODE_NAME_ERROR => return Ok(Answer::NoSuchName),
        _ => return Ok(Answer::Failed),
    }

    // The asked name and the names its CNAME chain reaches.
    let mut names = vec![asked];
    let mut ttl_s = u32::MAX;
    loop {
        let current = names.last().expect("never empty");
        let Some((_, ttl, target)) = cnames.iter().find(|(owner, _, _)| owner == current) else {
            break;
        };
        if names.len() > CNAME_STEPS_MAX {
            return Ok(Answer::Failed);
        }
        ttl_s = ttl_s.min(*ttl);
        names.push(target.clone());
    }
    let mut addrs: Vec<Ipv4> = Vec::new();
    for (owner, ttl, addr) in &addrs_of {
        if addrs.len() == ADDRS_MAX {
            break;
        }
        if names.contains(owner) && !addrs.contains(addr) {
            addrs.push(*addr);
            ttl_s = ttl_s.min(*ttl);
        }
    }
    if addrs.is_empty() {
        // The server was asked to recurse, so it chased the chain itself: no address for the
        // name or the end of its chain is no data (RFC 2308 §2.2).
        return Ok(Answer::NoSuchName);
    }
    Ok(Answer::Found { addrs, ttl_s })
}

/// A normalized name in the wire's form, lowercase: length-prefixed labels and a zero.
fn wire_name(name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len() + 2);
    for label in name.split('.').filter(|l| !l.is_empty()) {
        // A normalized label is at most 63 bytes.
        out.push(label.len() as u8);
        out.extend(label.bytes().map(|b| b.to_ascii_lowercase()));
    }
    out.push(0);
    out
}

/// The name at `at`, lowercased in the wire's form (pointers followed), and the offset just
/// after it where it is written (after its first pointer, if it has one).
fn read_name(msg: &[u8], at: usize) -> Result<(Vec<u8>, usize), Rejected> {
    let mut out = Vec::new();
    let mut pos = at;
    let mut after = None;
    let mut jumps = 0;
    loop {
        let len = *msg.get(pos).ok_or(Rejected::Malformed)?;
        match len & 0xC0 {
            0x00 if len == 0 => {
                out.push(0);
                return Ok((out, after.unwrap_or(pos + 1)));
            }
            0x00 => {
                let l = usize::from(len);
                let label = msg.get(pos + 1..pos + 1 + l).ok_or(Rejected::Malformed)?;
                out.push(len);
                out.extend(label.iter().map(u8::to_ascii_lowercase));
                // Room is left for the final zero.
                if out.len() >= WIRE_NAME_MAX {
                    return Err(Rejected::Malformed);
                }
                pos += 1 + l;
            }
            0xC0 => {
                let low = *msg.get(pos + 1).ok_or(Rejected::Malformed)?;
                let target = (usize::from(len & 0x3F) << 8) | usize::from(low);
                jumps += 1;
                if target >= pos || jumps > JUMPS_MAX {
                    return Err(Rejected::Malformed);
                }
                after.get_or_insert(pos + 2);
                pos = target;
            }
            // 0x40 and 0x80: reserved (RFC 6891 retired the extended label kinds).
            _ => return Err(Rejected::Malformed),
        }
    }
}

fn be16(msg: &[u8], at: usize) -> Result<u16, Rejected> {
    let b = msg.get(at..at + 2).ok_or(Rejected::Malformed)?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

fn be32(msg: &[u8], at: usize) -> Result<u32, Rejected> {
    let b = msg.get(at..at + 4).ok_or(Rejected::Malformed)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}
