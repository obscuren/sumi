//! Whom the system trusts and whom it blocks: the files (phase 12 https design §5.1, §5.2).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rustls::pki_types::TrustAnchor;

use crate::Error;
use crate::pem;

/// Where the files are.
pub struct Places {
    /// The system's list, the only file whose `Names:` lines count.
    pub trusted_file: PathBuf,
    /// What the admin adds.
    pub trusted_dir: PathBuf,
    /// What the admin blocks.
    pub blocked_dir: PathBuf,
}

pub struct Authorities {
    /// Without those whose key is blocked.
    pub trusted: Vec<TrustAnchor<'static>>,
    pub blocked: Vec<TrustAnchor<'static>>,
}

impl Places {
    pub fn sumi() -> Places {
        Places {
            trusted_file: "/sys/share/certs/trusted.pem".into(),
            trusted_dir: "/etc/certs/trusted".into(),
            blocked_dir: "/etc/certs/blocked".into(),
        }
    }

    /// Reads the files, or with `roots` that file in place of the trusted ones. The first fault
    /// is an error, a missing file or folder too.
    pub fn read(&self, roots: Option<&Path>) -> Result<Authorities, Error> {
        let mut trusted = match roots {
            Some(file) => read_file(file, false)?,
            None => {
                let mut trusted = read_file(&self.trusted_file, true)?;
                trusted.extend(read_folder(&self.trusted_dir, |_| Ok(()))?);
                trusted
            }
        };
        // A block that does nothing must not look like one that works.
        let blocked = read_folder(&self.blocked_dir, |other| {
            Err(fault(other, "its name does not end in .pem"))
        })?;
        trusted.retain(|authority| {
            key_bits(&authority.subject_public_key_info).is_some_and(|key| !holds(&blocked, key))
        });
        Ok(Authorities { trusted, blocked })
    }
}

/// Whether one of `authorities` has this key ([`key_bits`]), whatever its certificate.
pub fn holds(authorities: &[TrustAnchor], key: &[u8]) -> bool {
    authorities
        .iter()
        .any(|authority| key_bits(&authority.subject_public_key_info) == Some(key))
}

fn fault(path: &Path, why: impl ToString) -> Error {
    Error::File {
        path: path.to_owned(),
        why: why.to_string(),
    }
}

/// The files in `folder` whose names end in `.pem`. `other` decides on each other entry.
fn read_folder(
    folder: &Path,
    other: impl Fn(&Path) -> Result<(), Error>,
) -> Result<Vec<TrustAnchor<'static>>, Error> {
    let entries: Vec<_> = fs::read_dir(folder)
        .and_then(Iterator::collect::<io::Result<_>>)
        .map_err(|e| fault(folder, e))?;
    let mut found = Vec::new();
    for entry in entries {
        let path = entry.path();
        if entry.file_name().as_encoded_bytes().ends_with(b".pem") {
            found.extend(read_file(&path, false)?);
        } else {
            other(&path)?;
        }
    }
    Ok(found)
}

fn read_file(path: &Path, limits: bool) -> Result<Vec<TrustAnchor<'static>>, Error> {
    let text = fs::read(path).map_err(|e| fault(path, e))?;
    let found = pem::authorities(&text, limits).map_err(|why| fault(path, why))?;
    // One without a key to compare could be neither blocked nor found among the blocked.
    if found
        .iter()
        .any(|a| key_bits(&a.subject_public_key_info).is_none())
    {
        return Err(fault(path, "a certificate in it has no public key"));
    }
    Ok(found)
}

/// The key in the content of a `SubjectPublicKeyInfo` (RFC 5280 §4.1): its BIT STRING, without
/// the algorithm, which can be written in more than one way for the same key. `None` for anything
/// `webpki` could not use as a key either.
pub fn key_bits(info: &[u8]) -> Option<&[u8]> {
    let (_algorithm, rest) = der(info, SEQUENCE)?;
    match der(rest, BIT_STRING)? {
        // The first byte counts the unused bits at the end.
        ([0, key @ ..], []) if !key.is_empty() => Some(key),
        _ => None,
    }
}

pub const SEQUENCE: u8 = 0x30;
const BIT_STRING: u8 = 0x03;

/// The content of the DER value with this tag at the start of `bytes`, and what follows it. Up to
/// 64 KiB, as much as `webpki` reads.
pub fn der(bytes: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (&[found, first], rest) = bytes.split_first_chunk()?;
    let (len, rest) = match (first, rest) {
        (0..=0x7f, rest) => (usize::from(first), rest),
        // A longer form only for a length that needs it: DER writes each in one way.
        (0x81, [len @ 0x80..=0xff, rest @ ..]) => (usize::from(*len), rest),
        (0x82, [high @ 1..=0xff, low, rest @ ..]) => {
            (usize::from(u16::from_be_bytes([*high, *low])), rest)
        }
        _ => return None,
    };
    (found == tag).then(|| rest.split_at_checked(len))?
}
