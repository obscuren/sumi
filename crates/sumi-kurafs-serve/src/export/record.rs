//! The completion record (module docs of [`super`]): one file per generation, written whole,
//! checked whole by its own digest.
//!
//! The digests are BLAKE3 in its derive-key mode with a public context string: they tell a
//! torn, damaged or foreign file from a record, and they prove nothing about who wrote it
//! (anyone can compute them). What ties a record to its job is the job id and source id it
//! holds, compared with the job's; what ties it to its file is its generation, compared with
//! the generation in its file name.
//!
//! Version 2 uses [`super::resume_id`] in recovery. A v1 record lacks
//! evidence of the full root, selection and authority. Treat it as an
//! unrelated file, ineligible even for staging cleanup.
//!
//! Little-endian, one byte form: `SUMIEXPR`, `version: u16` (2), `flags: u16` (bit 0: the job
//! ran to its end), the job id (16 bytes), the source pool UUID (16) and commit (`u64`), the
//! generation (`u64`), staging reservation (`from`, `to`: `u64` each,
//! `from <= to`, `to` at most one past the largest staging number),
//! `count: u32`, the entries, then 32 bytes of BLAKE3 (derive-key mode,
//! context `org.sumi.export.record.v2`) over every byte before them.
//! The reservation describes the next batch. It cannot prove ownership
//! of any pre-existing file in recovery. An entry: the source path
//! (`u16` count, each component `u16` length and bytes), the final directory below the target
//! (the same, UTF-8), `state: u8` (1 staged, 2 published), the name changes and the renamed
//! flag (`u8` each), the file (an artifact), then `u8` 1 and the report artifact and the
//! damage counts (`len`, `unreadable`, `holes`: `u64` each) for a partial pair, or `u8` 0. An
//! artifact: its final name and its staging name (`u16` length and UTF-8 each), its length
//! (`u64`) and its content digest (32 bytes, BLAKE3 in derive-key mode with context
//! `org.sumi.export.content.v1`).
//! Anything else, or anything after the digest, is not a record. Decoding also checks every
//! name: a source component (1 to 255 bytes, no `/`, not `.` or `..`), a directory component
//! or final name ([`plain`]), and a staging name (`<8 digits>.TMP`), so a record never names
//! a path outside its directory or a staging name that is not one.

use alloc::string::String;
use alloc::vec::Vec;

use super::damage::DamageSummary;
use super::names::{MAX_NUMBER, staging_number};
use super::{SourceId, State};

const MAGIC: &[u8; 8] = b"SUMIEXPR";
const VERSION: u16 = 2;
const FLAG_CLOSED: u16 = 1;
/// The largest record read back.
pub(crate) const MAX_RECORD: u64 = 64 << 20;

/// Recovery can hold the prior generation and the one under inspection
/// together with two pools. Bound encoded bytes *and* the number of heap
/// allocations before collecting an untrusted path. The source walk
/// permits 8,192 files and charges at least 48 bytes per path component
/// in a 1 MiB budget. Adding the corresponding mapped directories still
/// fits under 65,536 components. The same limits apply when publishing.
pub(crate) const RECOVERY_BYTES: u64 = 4 << 20;
const RECOVERY_ENTRIES: usize = 8192;
const RECOVERY_COMPONENTS: usize = 65536;
pub(crate) const MAX_NAME: usize = 1024;
pub(crate) const MAX_COMPONENTS: usize = 4096;
const MAX_ENTRIES: u32 = 1 << 22;
const RECORD_KEY: &str = "org.sumi.export.record.v2";
const CONTENT_KEY: &str = "org.sumi.export.content.v1";

/// The content digest of an export file.
pub(crate) fn hasher() -> blake3::Hasher {
    blake3::Hasher::new_derive_key(CONTENT_KEY)
}

/// One file on the disk the record names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Artifact {
    pub(crate) name: String,
    pub(crate) staging: String,
    pub(crate) len: u64,
    pub(crate) hash: [u8; 32],
}

/// One exported file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) source: Vec<Vec<u8>>,
    pub(crate) dir: Vec<String>,
    pub(crate) state: State,
    pub(crate) name_changes: u8,
    pub(crate) renamed: bool,
    /// The file, or the `.partial` of a pair.
    pub(crate) file: Artifact,
    /// The `.damage.txt` of a pair, and the damage counts.
    pub(crate) report: Option<(Artifact, DamageSummary)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) job: [u8; 16],
    pub(crate) source: SourceId,
    pub(crate) generation: u64,
    pub(crate) closed: bool,
    /// Staging numbers reserved for the batch after this record: `from..to`.
    pub(crate) reserve: (u64, u64),
    pub(crate) entries: Vec<Entry>,
}

/// Whether `s` is a name a record may hold for a directory or a final file: 1 to 255
/// characters, no `/`, `\` or control character, not `.` or `..`.
pub(crate) fn plain(s: &str) -> bool {
    let n = s.chars().count();
    (1..=255).contains(&n)
        && s != "."
        && s != ".."
        && !s.chars().any(|c| c == '/' || c == '\\' || c.is_control())
}

/// Whether `c` is a Kura name a record may hold: 1 to 255 bytes, no `/` or NUL, not `.` or
/// `..`.
pub(crate) fn kura_name(c: &[u8]) -> bool {
    (1..=255).contains(&c.len())
        && c != b"."
        && c != b".."
        && !c.iter().any(|&b| b == b'/' || b == 0)
}

fn put16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put_bytes(b: &mut Vec<u8>, s: &[u8]) {
    put16(b, s.len().min(usize::from(u16::MAX)) as u16);
    b.extend_from_slice(s);
}

fn put_artifact(b: &mut Vec<u8>, a: &Artifact) {
    put_bytes(b, a.name.as_bytes());
    put_bytes(b, a.staging.as_bytes());
    put64(b, a.len);
    b.extend_from_slice(&a.hash);
}

fn put_entry(b: &mut Vec<u8>, e: &Entry) {
    put16(b, e.source.len() as u16);
    for c in &e.source {
        put_bytes(b, c);
    }
    put16(b, e.dir.len() as u16);
    for c in &e.dir {
        put_bytes(b, c.as_bytes());
    }
    b.push(match e.state {
        State::Staged => 1,
        State::Published => 2,
    });
    b.push(e.name_changes);
    b.push(u8::from(e.renamed));
    put_artifact(b, &e.file);
    match &e.report {
        None => b.push(0),
        Some((a, d)) => {
            b.push(1);
            put_artifact(b, a);
            put64(b, d.len);
            put64(b, d.unreadable);
            put64(b, d.holes);
        }
    }
}

/// The bytes of a record but its entries: the header, the entry count and the digest.
pub(crate) const RECORD_HEAD: u64 = 8 + 2 + 2 + 16 + 16 + 8 + 8 + 8 + 8 + 4 + 32;

/// The bytes entry `e` takes in a record.
pub(crate) fn entry_len(e: &Entry) -> u64 {
    let mut b = Vec::new();
    put_entry(&mut b, e);
    b.len() as u64
}

/// The most bytes an entry for a file at `source`, published in `dir`, can take in a record:
/// its final and staging names as long as a name can be (255 characters of 4 bytes), with a
/// damage report.
pub(crate) fn entry_bound(source: &[Vec<u8>], dir: &[String]) -> u64 {
    const ARTIFACT: u64 = 2 + 4 * 255 + 2 + 4 * 255 + 8 + 32;
    let path = |n: usize, bytes: usize| 2 + 2 * n as u64 + bytes as u64;
    path(source.len(), source.iter().map(Vec::len).sum())
        + path(dir.len(), dir.iter().map(String::len).sum())
        + 3
        + ARTIFACT
        + 1
        + ARTIFACT
        + 24
}

impl Record {
    /// Refuse a new generation before allocating the serialized copy.
    /// No recovery run may publish a record its decoder cannot revisit.
    pub(crate) fn fits_recovery(&self) -> bool {
        self.entries.len() <= RECOVERY_ENTRIES
            && self
                .entries
                .iter()
                .map(|e| e.source.len() + e.dir.len())
                .sum::<usize>()
                <= RECOVERY_COMPONENTS
            && RECORD_HEAD + self.entries.iter().map(entry_len).sum::<u64>() <= RECOVERY_BYTES
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(MAGIC);
        put16(&mut b, VERSION);
        put16(&mut b, if self.closed { FLAG_CLOSED } else { 0 });
        b.extend_from_slice(&self.job);
        b.extend_from_slice(&self.source.pool);
        put64(&mut b, self.source.commit);
        put64(&mut b, self.generation);
        put64(&mut b, self.reserve.0);
        put64(&mut b, self.reserve.1);
        b.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for e in &self.entries {
            put_entry(&mut b, e);
        }
        let digest = blake3::Hasher::new_derive_key(RECORD_KEY)
            .update(&b)
            .finalize();
        b.extend_from_slice(digest.as_bytes());
        b
    }

    /// The record in `b`, read from the file of generation `named` (`<named>.REC`), or `None`
    /// for anything that is not one whole record of that generation.
    pub(crate) fn decode(b: &[u8], named: u64) -> Option<Record> {
        Self::decode_with_limits(b, named, MAX_RECORD, MAX_ENTRIES as usize, usize::MAX)
    }

    pub(crate) fn decode_recovery(b: &[u8], named: u64) -> Option<Record> {
        Self::decode_with_limits(
            b,
            named,
            RECOVERY_BYTES,
            RECOVERY_ENTRIES,
            RECOVERY_COMPONENTS,
        )
    }

    fn decode_with_limits(
        b: &[u8],
        named: u64,
        bytes: u64,
        entries_limit: usize,
        mut components: usize,
    ) -> Option<Record> {
        if b.len() as u64 > bytes {
            return None;
        }
        let body_len = b.len().checked_sub(32)?;
        let (body, digest) = b.split_at(body_len);
        let want = blake3::Hasher::new_derive_key(RECORD_KEY)
            .update(body)
            .finalize();
        if want.as_bytes() != digest {
            return None;
        }
        let mut c = Cursor(body);
        if c.take(8)? != MAGIC || c.u16()? != VERSION {
            return None;
        }
        let flags = c.u16()?;
        if flags & !FLAG_CLOSED != 0 {
            return None;
        }
        let job = c.array()?;
        let pool = c.array()?;
        let commit = c.u64()?;
        let generation = c.u64()?;
        if generation != named {
            return None;
        }
        let reserve = (c.u64()?, c.u64()?);
        if reserve.0 > reserve.1 || reserve.1 > MAX_NUMBER + 1 {
            return None;
        }
        let count = c.u32()?;
        if count as usize > entries_limit {
            return None;
        }
        let mut entries = Vec::new();
        for _ in 0..count {
            let n = usize::from(c.u16()?);
            if n == 0 || n > MAX_COMPONENTS {
                return None;
            }
            components = components.checked_sub(n)?;
            let mut source = Vec::with_capacity(n);
            for _ in 0..n {
                let b = c.bytes()?;
                if !kura_name(b) {
                    return None;
                }
                source.push(b.to_vec());
            }
            let n = usize::from(c.u16()?);
            if n > MAX_COMPONENTS {
                return None;
            }
            components = components.checked_sub(n)?;
            let mut dir = Vec::with_capacity(n);
            for _ in 0..n {
                let t = c.text()?;
                if !plain(&t) {
                    return None;
                }
                dir.push(t);
            }
            let state = match c.u8()? {
                1 => State::Staged,
                2 => State::Published,
                _ => return None,
            };
            let name_changes = c.u8()?;
            let renamed = match c.u8()? {
                0 => false,
                1 => true,
                _ => return None,
            };
            let file = c.artifact()?;
            let report = match c.u8()? {
                0 => None,
                1 => {
                    let a = c.artifact()?;
                    let d = DamageSummary {
                        len: c.u64()?,
                        unreadable: c.u64()?,
                        holes: c.u64()?,
                    };
                    Some((a, d))
                }
                _ => return None,
            };
            entries.push(Entry {
                source,
                dir,
                state,
                name_changes,
                renamed,
                file,
                report,
            });
        }
        if !c.0.is_empty() {
            return None;
        }
        Some(Record {
            job,
            source: SourceId { pool, commit },
            generation,
            closed: flags & FLAG_CLOSED != 0,
            reserve,
            entries,
        })
    }
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.array()?))
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = usize::from(self.u16()?);
        if n == 0 || n > MAX_NAME {
            return None;
        }
        self.take(n)
    }
    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }
    fn artifact(&mut self) -> Option<Artifact> {
        let a = Artifact {
            name: self.text()?,
            staging: self.text()?,
            len: self.u64()?,
            hash: self.array()?,
        };
        (plain(&a.name) && staging_number(&a.staging).is_some()).then_some(a)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn record() -> Record {
        let a = |name: &str, staging: &str| Artifact {
            name: name.into(),
            staging: staging.into(),
            len: 3,
            hash: [1; 32],
        };
        Record {
            job: [2; 16],
            source: SourceId {
                pool: [3; 16],
                commit: 4,
            },
            generation: 5,
            closed: true,
            reserve: (10, 20),
            entries: alloc::vec![Entry {
                source: alloc::vec![b"dir".to_vec(), b"f".to_vec()],
                dir: alloc::vec!["dir".into()],
                state: State::Published,
                name_changes: 0,
                renamed: false,
                file: a("f", "00000001.TMP"),
                report: Some((
                    a("f.damage.txt", "00000002.TMP"),
                    DamageSummary {
                        len: 3,
                        unreadable: 1,
                        holes: 0,
                    },
                )),
            }],
        }
    }

    #[test]
    fn recovery_charges_component_allocations_before_collecting_names() {
        let mut r = record();
        // Many one-byte path components cost much more in memory than
        // on disk. Neither the file length nor the entry count catches it.
        r.entries[0].source = alloc::vec![b"x".to_vec();64];
        r.entries = alloc::vec![r.entries[0].clone();1025];
        let bytes = r.encode();
        assert!(bytes.len() < 1 << 20);
        assert!(!r.fits_recovery());
        assert!(Record::decode(&bytes, 5).is_some());
        assert!(Record::decode_recovery(&bytes, 5).is_none());
        let mut r = record();
        assert!(r.fits_recovery());
        assert_eq!(Record::decode_recovery(&r.encode(), 5), Some(r.clone()));
        r.entries = alloc::vec![r.entries[0].clone();8193];
        assert!(Record::decode_recovery(&r.encode(), 5).is_none());
    }

    #[test]
    fn a_record_round_trips() {
        let r = record();
        assert_eq!(Record::decode(&r.encode(), 5), Some(r));
    }

    #[test]
    fn recovery_uses_only_v2_records() {
        let mut bytes = record().encode();
        let body_len = bytes.len() - 32;
        let (body, checksum) = bytes.split_at_mut(body_len);
        assert_eq!(
            checksum,
            [
                145, 227, 216, 200, 138, 241, 79, 31, 213, 167, 159, 124, 134, 104, 231, 131, 36,
                60, 94, 90, 126, 28, 11, 11, 211, 152, 45, 147, 55, 32, 142, 150
            ]
        );
        body[8..10].copy_from_slice(&1u16.to_le_bytes());
        // Even a well-formed legacy record cannot supply the evidence required in 7C.
        for key in ["org.sumi.export.record.v1", RECORD_KEY] {
            let (body, checksum) = bytes.split_at_mut(body_len);
            checksum.copy_from_slice(&blake3::derive_key(key, body));
            assert_eq!(Record::decode(&bytes, 5), None);
        }
    }

    #[test]
    fn a_record_under_another_generations_name_is_not_one() {
        let r = record();
        assert_eq!(Record::decode(&r.encode(), 4), None);
        assert_eq!(Record::decode(&r.encode(), 6), None);
    }

    #[test]
    fn a_record_naming_a_path_outside_its_directory_is_not_one() {
        let bad: [fn(&mut Record); 12] = [
            |r| r.entries[0].dir[0] = "..".into(),
            |r| r.entries[0].dir[0] = ".".into(),
            |r| r.entries[0].dir[0] = "a/b".into(),
            |r| r.entries[0].dir[0] = "a\\b".into(),
            |r| r.entries[0].file.name = "../f".into(),
            |r| r.entries[0].file.name = "f\u{1}".into(),
            |r| r.entries[0].file.staging = "f".into(),
            |r| r.entries[0].file.staging = "../00000001.TMP".into(),
            |r| r.entries[0].report.as_mut().unwrap().0.staging = "00000002.REC".into(),
            |r| r.entries[0].source[0] = b"..".to_vec(),
            |r| r.entries[0].source[1] = b"a/b".to_vec(),
            |r| r.reserve = (20, 10),
        ];
        for (i, f) in bad.iter().enumerate() {
            let mut r = record();
            f(&mut r);
            assert_eq!(Record::decode(&r.encode(), 5), None, "case {i}");
        }
        let mut r = record();
        r.entries[0].file.name = "x".repeat(256);
        assert_eq!(
            Record::decode(&r.encode(), 5),
            None,
            "a name over 255 characters"
        );
        let mut r = record();
        r.reserve = (0, MAX_NUMBER + 2);
        assert_eq!(
            Record::decode(&r.encode(), 5),
            None,
            "a reservation past the numbers"
        );
    }
}
