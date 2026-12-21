//! `/etc/hosts` (phase 11 spec §5.5; milestone 3 plan, decision 5): `address name [alias …]`
//! per line, `#` to the end of a line a comment, IPv4 addresses only.
//!
//! A line whose address is not a dotted quad (an IPv6 address, `300.1.1.1`, `010.0.0.1`), that
//! has no name, or that has a name breaking the name rules is skipped whole; the rest are
//! kept. Only the first [`HOSTS_MAX_BYTES`] are read (a line cut there is dropped) and at most
//! [`HOSTS_ENTRIES_MAX`] names kept; a name keeps at most [`ADDRS_MAX`] addresses, in file
//! order. The program (milestone 3 Task 4) reads the file again when it changes and hands the
//! resolver the result; a missing file is an empty [`Hosts`].

use std::collections::HashMap;

use crate::Ipv4;
use crate::name::{dotted_quad, normalize};
use crate::wire::ADDRS_MAX;

/// The most of the file read.
pub const HOSTS_MAX_BYTES: usize = 64 << 10;
/// The most names kept.
pub const HOSTS_ENTRIES_MAX: usize = 1024;

/// The names `/etc/hosts` gives, each normalized.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hosts {
    names: HashMap<String, Vec<Ipv4>>,
}

impl Hosts {
    /// The names in `text`, bad lines skipped.
    pub fn parse(text: &str) -> Hosts {
        let mut text = text.as_bytes();
        if text.len() > HOSTS_MAX_BYTES {
            // Keep whole lines only.
            let cut = &text[..HOSTS_MAX_BYTES];
            text = match cut.iter().rposition(|&b| b == b'\n') {
                Some(nl) => &cut[..nl + 1],
                None => &[],
            };
        }
        // The cut is at a newline, so the text is still UTF-8; a lossy read cannot fail.
        let text = String::from_utf8_lossy(text);
        let mut names: HashMap<String, Vec<Ipv4>> = HashMap::new();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("");
            let mut words = line.split_ascii_whitespace();
            let Some(addr) = words.next().and_then(dotted_quad) else {
                continue;
            };
            let Ok(line_names) = words.map(normalize).collect::<Result<Vec<_>, _>>() else {
                continue;
            };
            for name in line_names {
                if let Some(addrs) = names.get_mut(&name) {
                    if addrs.len() < ADDRS_MAX && !addrs.contains(&addr) {
                        addrs.push(addr);
                    }
                } else if names.len() < HOSTS_ENTRIES_MAX {
                    names.insert(name, vec![addr]);
                }
            }
        }
        Hosts { names }
    }

    /// The addresses of `name` (normalized), if the file names it.
    pub fn lookup(&self, name: &str) -> Option<Vec<Ipv4>> {
        self.names.get(name).cloned()
    }
}
