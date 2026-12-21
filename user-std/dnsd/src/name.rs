//! The name rules (milestone 3 plan, decision 5) and the names `dnsd` answers itself
//! (decision 6).
//!
//! A name is at most [`NAME_MAX`] bytes, a final `.` included; the final `.` is dropped; each
//! label is 1–63 bytes of ASCII letters, digits, `-` and `_`; case is ignored, so a normalized
//! name is lowercase. Anything else is `INVALID`.

use sumi_abi::Error;
use sumi_proto::dns::NAME_MAX;
use sumi_proto::{Status, from_error};

use crate::Ipv4;

/// The longest label, in bytes.
pub const LABEL_MAX: usize = 63;

/// `name` in its normal form (lowercase, no final `.`), or `INVALID` if it breaks the rules.
pub fn normalize(name: &str) -> Result<String, Status> {
    let invalid = from_error(Error::Invalid);
    if name.len() > NAME_MAX {
        return Err(invalid);
    }
    let bare = name.strip_suffix('.').unwrap_or(name);
    if bare.is_empty() {
        return Err(invalid);
    }
    let label_ok = |l: &str| {
        (1..=LABEL_MAX).contains(&l.len())
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    if !bare.split('.').all(label_ok) {
        return Err(invalid);
    }
    Ok(bare.to_ascii_lowercase())
}

/// The address a dotted-quad name spells (`10.0.2.15`): four decimal parts of 0–255, with no
/// leading zero (so `010` is not read as octal by anyone); `None` for any other name.
pub fn dotted_quad(name: &str) -> Option<Ipv4> {
    let mut out = [0u8; 4];
    let mut parts = name.split('.');
    for byte in &mut out {
        let part = parts.next()?;
        if part.is_empty()
            || part.len() > 3
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *byte = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// Whether a normalized name is `localhost` or ends in `.localhost` (RFC 6761): 127.0.0.1.
pub fn is_localhost(name: &str) -> bool {
    name == "localhost" || name.ends_with(".localhost")
}
