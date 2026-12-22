//! Trusted installation media (KuraFS stage 6, increment 6M-1; recovery spec "Provisioning and
//! interruption" and "Installation media"; owner rulings Q14-Q16 of 2026-12-19).
//!
//! A build's sealed system content (the files of its volume `sys`) is described by a
//! [`Manifest`]: a format version, the build's [`Identity`] (architecture and a label) and one
//! [`Entry`] per file (path, mode, size and content digest), sorted by path. The manifest has
//! exactly one byte form ([`Manifest::encode`]); [`Manifest::decode`] refuses every other form
//! with a typed [`ManifestError`], so equal manifests have equal bytes and equal digests.
//!
//! **Trust (Q14).** The boot module carries a [`Pin`] (6M-1b): the architecture and the
//! [`manifest_digest`] of its own build's manifest. Media is trusted only if its manifest's
//! digest equals the pin ([`verify_manifest`]); each file is then trusted only if its bytes
//! match its entry ([`verify_entry`], [`ContentHasher`]). Nothing the media says about itself
//! establishes trust: a checksum supplied by the media is just more media. Reinstall uses
//! the same build. Its pinned `etc/system` declares the supported pool
//! and data versions. Kura checks those against the installed state. Signatures come in Phase 10b.
//!
//! **Media (Q15).** A Kura pool on `blk1` with the volume [`MEDIA_VOLUME`]: the manifest at
//! [`MEDIA_MANIFEST`] and each entry's bytes at [`MEDIA_CONTENT`]`/<path>`. **Scope (Q16).**
//! Only sealed system content is described; the ESP (kernel, boot module, Limine) stays with
//! xtask.
//!
//! Every input here is untrusted: malformed bytes are an `Err`, never a panic, an index out of
//! bounds or an allocation the input sizes beyond [`MAX_MANIFEST_BYTES`].
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::string::String;
use alloc::vec::Vec;

#[cfg(test)]
mod tests;

/// A BLAKE3 digest.
pub type Digest = [u8; 32];

/// The manifest format this code writes and the only one it reads.
pub const FORMAT_VERSION: u16 = 1;
/// The first bytes of every manifest.
pub const MAGIC: [u8; 8] = *b"SUMIINST";
/// The largest manifest read, checked before anything else.
pub const MAX_MANIFEST_BYTES: usize = 4 << 20;
/// The most entries a manifest holds.
pub const MAX_ENTRIES: usize = 16384;
/// The longest entry path, in bytes.
pub const PATH_MAX: usize = 1024;
/// The longest path component, in bytes (a Kura name's limit).
pub const NAME_MAX: usize = 255;
/// The longest build label, in bytes.
pub const LABEL_MAX: usize = 64;
/// The mode bits an entry may carry: permissions only, no set-id or sticky bit.
pub const MODE_MAX: u16 = 0o777;

/// The Kura volume of installation media that holds the manifest and the content (Q15).
pub const MEDIA_VOLUME: &str = "install";
/// The manifest's path in [`MEDIA_VOLUME`].
pub const MEDIA_MANIFEST: &str = "manifest";
/// The folder of [`MEDIA_VOLUME`] that holds each entry's bytes at `<folder>/<path>`.
pub const MEDIA_CONTENT: &str = "sys";
/// The pin's path in the boot module ([`Pin::encode`]).
pub const PIN_PATH: &str = "etc/install.pin";

/// BLAKE3 key-derivation contexts: a manifest digest is never a content digest.
const MANIFEST_CONTEXT: &str = "org.sumi.install.manifest.v1";
const CONTENT_CONTEXT: &str = "org.sumi.install.content.v1";

/// The fixed header: magic, version, architecture, reserved byte, label length.
const HEADER: usize = 8 + 2 + 1 + 1 + 2;
/// An entry's bytes besides its path: path length, mode, size, digest.
const ENTRY_FIXED: usize = 2 + 2 + 8 + 32;

/// The architecture a build runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    /// Its byte in a manifest.
    pub const fn byte(self) -> u8 {
        match self {
            Self::X86_64 => 1,
            Self::Aarch64 => 2,
        }
    }

    /// The architecture of the manifest byte `b`, if any.
    pub const fn from_byte(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::X86_64),
            2 => Some(Self::Aarch64),
            _ => None,
        }
    }

    /// Its name, as a pin and the build tools spell it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    /// The architecture named `name` ([`Arch::name`]), if any.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "x86_64" => Some(Self::X86_64),
            "aarch64" => Some(Self::Aarch64),
            _ => None,
        }
    }
}

/// Which build a manifest describes. Informative: only the pinned digest makes it trusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub arch: Arch,
    /// Printable ASCII, 1 to [`LABEL_MAX`] bytes (for example `sumi 1a2b3c4 19 Dec 2026`).
    pub label: String,
}

/// One file of the sealed system content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Relative to the root of `sys`: components of 1 to [`NAME_MAX`] printable ASCII bytes
    /// separated by single `/`, none `.`, `..` or `.versions` (a name Kura keeps for itself),
    /// at most [`PATH_MAX`] bytes in all. A reader that names the file with a prefix (`sys/`
    /// on the media, `/sys/` in the guest) must allow for it within its own path limit.
    ///
    /// A writer matches `sync_sys`: the file is owned by uid 0 and gid 0, and each folder on
    /// its path is implied, made owned 0/0 with mode `0o755`.
    pub path: String,
    /// At most [`MODE_MAX`].
    pub mode: u16,
    pub size: u64,
    /// [`content_digest`] of the file's bytes.
    pub digest: Digest,
}

impl Entry {
    /// The entry of a file at `path` with `mode` holding `content`.
    pub fn of(path: &str, mode: u16, content: &[u8]) -> Self {
        Self {
            path: path.into(),
            mode,
            size: content.len() as u64,
            digest: content_digest(content),
        }
    }
}

/// Why a manifest could not be built or read. An index names an entry in path order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// The bytes end inside a field.
    Truncated,
    /// The bytes do not start with [`MAGIC`].
    BadMagic,
    /// A format version other than [`FORMAT_VERSION`]: one from the future, or zero.
    Version(u16),
    /// An architecture byte no [`Arch`] has.
    BadArch(u8),
    /// The reserved header byte is not zero.
    Reserved,
    /// The label is empty, longer than [`LABEL_MAX`] or not printable ASCII.
    BadLabel,
    /// Over [`MAX_MANIFEST_BYTES`] or [`MAX_ENTRIES`], or sizes whose total overflows `u64`.
    TooLarge,
    /// No entries.
    Empty,
    /// An entry's path breaks the [`Entry::path`] rules.
    BadPath(usize),
    /// An entry's mode is over [`MODE_MAX`].
    BadMode(usize),
    /// An entry's path sorts before the previous one's.
    OutOfOrder(usize),
    /// An entry's path equals the previous one's.
    Duplicate(usize),
    /// An entry's path is a folder another entry lies in.
    FileHoldsFiles(usize),
    /// Bytes follow the last entry.
    Trailing,
}

/// A validated manifest: entries sorted by path, each unique, each path a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    identity: Identity,
    entries: Vec<Entry>,
}

impl Manifest {
    /// The manifest of `entries` (in any order) for the build `identity`. Refuses what
    /// [`Manifest::decode`] would refuse; [`ManifestError::OutOfOrder`] cannot happen here.
    pub fn new(identity: Identity, mut entries: Vec<Entry>) -> Result<Self, ManifestError> {
        entries.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
        let manifest = Self { identity, entries };
        manifest.check()?;
        Ok(manifest)
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The entries, sorted by path.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The entry at `path`, if any.
    pub fn entry(&self, path: &str) -> Option<&Entry> {
        self.entries
            .binary_search_by(|e| e.path.as_bytes().cmp(path.as_bytes()))
            .ok()
            .map(|i| &self.entries[i])
    }

    /// The sum of the entries' sizes (checked not to overflow when built or read).
    pub fn total_size(&self) -> u64 {
        self.entries.iter().map(|e| e.size).sum()
    }

    /// The one byte form of this manifest. All integers are little-endian:
    /// `MAGIC`, `version: u16`, `arch: u8`, `0: u8`, `label_len: u16`, `label`,
    /// `count: u32`, then per entry `path_len: u16`, `path`, `mode: u16`, `size: u64`,
    /// `digest: [u8; 32]`, and nothing after.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.encoded_len());
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.push(self.identity.arch.byte());
        out.push(0);
        out.extend_from_slice(&(self.identity.label.len() as u16).to_le_bytes());
        out.extend_from_slice(self.identity.label.as_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for e in &self.entries {
            out.extend_from_slice(&(e.path.len() as u16).to_le_bytes());
            out.extend_from_slice(e.path.as_bytes());
            out.extend_from_slice(&e.mode.to_le_bytes());
            out.extend_from_slice(&e.size.to_le_bytes());
            out.extend_from_slice(&e.digest);
        }
        out
    }

    /// Reads the byte form [`Manifest::encode`] writes, and only it: every other byte string is
    /// a [`ManifestError`]. Decoding does not make a manifest trusted ([`verify_manifest`]).
    pub fn decode(bytes: &[u8]) -> Result<Self, ManifestError> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        let mut r = Reader(bytes);
        let identity = header(&mut r)?;
        let count = r.u32()? as usize;
        if count == 0 {
            return Err(ManifestError::Empty);
        }
        if count > MAX_ENTRIES {
            return Err(ManifestError::TooLarge);
        }
        // The count is the input's: reserve no more than the bytes left could hold.
        let mut entries: Vec<Entry> = Vec::with_capacity(count.min(r.0.len() / ENTRY_FIXED));
        for i in 0..count {
            let len = r.u16()? as usize;
            let path = r.take(len)?;
            let path = path_str(path).ok_or(ManifestError::BadPath(i))?;
            let mode = r.u16()?;
            let size = r.u64()?;
            let digest: Digest = r
                .take(32)?
                .try_into()
                .map_err(|_| ManifestError::Truncated)?;
            entries.push(Entry {
                path: path.into(),
                mode,
                size,
                digest,
            });
        }
        if !r.0.is_empty() {
            return Err(ManifestError::Trailing);
        }
        let manifest = Self { identity, entries };
        manifest.check()?;
        Ok(manifest)
    }

    /// [`manifest_digest`] of [`Manifest::encode`].
    pub fn digest(&self) -> Digest {
        manifest_digest(&self.encode())
    }

    /// The length of [`Manifest::encode`]'s bytes, without making them.
    fn encoded_len(&self) -> usize {
        HEADER
            + self.identity.label.len()
            + 4
            + self
                .entries
                .iter()
                .map(|e| ENTRY_FIXED + e.path.len())
                .sum::<usize>()
    }

    /// The pin for a boot module of this build to carry.
    pub fn pin(&self) -> Pin {
        Pin {
            arch: self.identity.arch,
            digest: self.digest(),
        }
    }

    /// Every rule of the byte form but the framing: the label, the count, each path and mode,
    /// strict path order, the sizes' total, and no path a folder of another.
    fn check(&self) -> Result<(), ManifestError> {
        if !label_ok(self.identity.label.as_bytes()) {
            return Err(ManifestError::BadLabel);
        }
        if self.entries.is_empty() {
            return Err(ManifestError::Empty);
        }
        if self.entries.len() > MAX_ENTRIES {
            return Err(ManifestError::TooLarge);
        }
        // Checked here too so that [`Manifest::new`] never makes bytes `decode` refuses.
        if self.encoded_len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        let mut total: u64 = 0;
        for (i, e) in self.entries.iter().enumerate() {
            if path_str(e.path.as_bytes()).is_none() {
                return Err(ManifestError::BadPath(i));
            }
            if e.mode > MODE_MAX {
                return Err(ManifestError::BadMode(i));
            }
            if i > 0 {
                match self.entries[i - 1].path.as_bytes().cmp(e.path.as_bytes()) {
                    core::cmp::Ordering::Less => {}
                    core::cmp::Ordering::Equal => return Err(ManifestError::Duplicate(i)),
                    core::cmp::Ordering::Greater => return Err(ManifestError::OutOfOrder(i)),
                }
            }
            total = total.checked_add(e.size).ok_or(ManifestError::TooLarge)?;
        }
        // The entries are sorted, so the paths under `p/` are one run starting at the first
        // path not below `p/`: one search per entry, and nothing allocated whatever the input.
        for (i, e) in self.entries.iter().enumerate() {
            let p = e.path.as_bytes();
            let at = self
                .entries
                .partition_point(|o| below_folder(o.path.as_bytes(), p));
            if self.entries.get(at).is_some_and(|o| {
                let o = o.path.as_bytes();
                o.starts_with(p) && o.get(p.len()) == Some(&b'/')
            }) {
                return Err(ManifestError::FileHoldsFiles(i));
            }
        }
        Ok(())
    }
}

/// The identity a manifest's header claims, read without its entries and without trust: for
/// telling an operator what the media says it is (for example a wrong architecture) when
/// [`verify_manifest`] refuses it.
pub fn identify(bytes: &[u8]) -> Result<Identity, ManifestError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::TooLarge);
    }
    header(&mut Reader(bytes))
}

/// The digest of a manifest's bytes: BLAKE3 keyed for manifests.
pub fn manifest_digest(bytes: &[u8]) -> Digest {
    let mut h = blake3::Hasher::new_derive_key(MANIFEST_CONTEXT);
    h.update(bytes);
    *h.finalize().as_bytes()
}

/// The digest of a file's bytes: BLAKE3 keyed for content.
pub fn content_digest(bytes: &[u8]) -> Digest {
    let mut h = ContentHasher::new();
    h.update(bytes);
    h.finish().1
}

/// [`content_digest`] over bytes that arrive in pieces, with their count.
#[derive(Clone)]
pub struct ContentHasher {
    hasher: blake3::Hasher,
    size: u64,
}

impl Default for ContentHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentHasher {
    pub fn new() -> Self {
        Self {
            hasher: blake3::Hasher::new_derive_key(CONTENT_CONTEXT),
            size: 0,
        }
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.size = self.size.saturating_add(bytes.len() as u64);
        self.hasher.update(bytes);
    }

    /// The bytes' count and digest.
    pub fn finish(&self) -> (u64, Digest) {
        (self.size, *self.hasher.finalize().as_bytes())
    }

    /// Whether the bytes seen are exactly `entry`'s ([`verify_entry`]).
    pub fn verify(&self, entry: &Entry) -> Result<(), EntryError> {
        let (size, digest) = self.finish();
        check_entry(entry, size, digest)
    }
}

/// Why a file's bytes are not its entry's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryError {
    /// The file's length is not the entry's size.
    SizeMismatch { expected: u64, found: u64 },
    /// The length matches but the digest does not.
    DigestMismatch,
}

/// Whether `content` is exactly the file `entry` describes: its size, then its digest.
pub fn verify_entry(entry: &Entry, content: &[u8]) -> Result<(), EntryError> {
    let mut h = ContentHasher::new();
    h.update(content);
    h.verify(entry)
}

fn check_entry(entry: &Entry, size: u64, digest: Digest) -> Result<(), EntryError> {
    if size != entry.size {
        return Err(EntryError::SizeMismatch {
            expected: entry.size,
            found: size,
        });
    }
    if digest != entry.digest {
        return Err(EntryError::DigestMismatch);
    }
    Ok(())
}

/// What the boot module pins (Q14): the build's architecture and its manifest's digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub arch: Arch,
    pub digest: Digest,
}

/// Why a pin file could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinError {
    /// Not the three lines [`Pin::encode`] writes.
    Malformed,
    /// A pin format other than 1.
    Version,
    /// An architecture no [`Arch`] names.
    BadArch,
}

const PIN_FIRST: &str = "sumi install pin ";

impl Pin {
    /// The pin file: `sumi install pin 1`, `arch <name>` and `manifest <64 lowercase hex>`,
    /// each line ending in a newline.
    pub fn encode(&self) -> String {
        let mut out = String::with_capacity(PIN_FIRST.len() + 2 + 5 + 8 + 9 + 64 + 1);
        out.push_str(PIN_FIRST);
        out.push_str("1\narch ");
        out.push_str(self.arch.name());
        out.push_str("\nmanifest ");
        for b in self.digest {
            out.push(HEX[usize::from(b >> 4)] as char);
            out.push(HEX[usize::from(b & 15)] as char);
        }
        out.push('\n');
        out
    }

    /// Reads the file [`Pin::encode`] writes, byte for byte, and nothing else.
    pub fn decode(bytes: &[u8]) -> Result<Self, PinError> {
        let text = core::str::from_utf8(bytes).map_err(|_| PinError::Malformed)?;
        let mut lines = text.split('\n');
        let first = lines.next().ok_or(PinError::Malformed)?;
        let version = first.strip_prefix(PIN_FIRST).ok_or(PinError::Malformed)?;
        if version != "1" {
            return Err(
                if !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()) {
                    PinError::Version
                } else {
                    PinError::Malformed
                },
            );
        }
        let arch = lines
            .next()
            .and_then(|l| l.strip_prefix("arch "))
            .ok_or(PinError::Malformed)?;
        let arch = Arch::from_name(arch).ok_or(PinError::BadArch)?;
        let hex = lines
            .next()
            .and_then(|l| l.strip_prefix("manifest "))
            .ok_or(PinError::Malformed)?;
        if hex.len() != 64 {
            return Err(PinError::Malformed);
        }
        let mut digest = [0u8; 32];
        for (i, pair) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            digest[i] = (nibble(pair[0])? << 4) | nibble(pair[1])?;
        }
        // Exactly three lines, each ended by a newline.
        if lines.next() != Some("") || lines.next().is_some() {
            return Err(PinError::Malformed);
        }
        Ok(Self { arch, digest })
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// A lowercase hex digit's value.
fn nibble(b: u8) -> Result<u8, PinError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err(PinError::Malformed),
    }
}

/// Why media's manifest is not trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// Over [`MAX_MANIFEST_BYTES`]: refused before it is hashed.
    TooLarge,
    /// The architecture is not the pin's. With a digest that is not the pin's either, `found`
    /// is the header's own untrusted claim and only names the likely reason for the refusal;
    /// with the pin's digest the pin's architecture line is wrong. Refused either way.
    WrongArchitecture { found: Arch, expected: Arch },
    /// The digest is not the pin's: altered, corrupt or another build's media.
    DigestMismatch,
    /// The digest is the pin's but the bytes do not read: the pin was not made by
    /// [`Manifest::pin`].
    Malformed(ManifestError),
}

/// The manifest of `bytes` if and only if their digest is `pin`'s: the one rule that makes
/// media trusted (Q14). The digest is compared before anything is decoded, then the trusted
/// bytes are decoded strictly and their architecture checked against the pin.
pub fn verify_manifest(bytes: &[u8], pin: &Pin) -> Result<Manifest, VerifyError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(VerifyError::TooLarge);
    }
    if manifest_digest(bytes) != pin.digest {
        return Err(match identify(bytes) {
            Ok(claimed) if claimed.arch != pin.arch => VerifyError::WrongArchitecture {
                found: claimed.arch,
                expected: pin.arch,
            },
            _ => VerifyError::DigestMismatch,
        });
    }
    let manifest = Manifest::decode(bytes).map_err(VerifyError::Malformed)?;
    if manifest.identity.arch != pin.arch {
        return Err(VerifyError::WrongArchitecture {
            found: manifest.identity.arch,
            expected: pin.arch,
        });
    }
    Ok(manifest)
}

/// The header through the label.
fn header(r: &mut Reader<'_>) -> Result<Identity, ManifestError> {
    if r.take(MAGIC.len())? != MAGIC {
        return Err(ManifestError::BadMagic);
    }
    let version = r.u16()?;
    if version != FORMAT_VERSION {
        return Err(ManifestError::Version(version));
    }
    let arch = r.u8()?;
    let arch = Arch::from_byte(arch).ok_or(ManifestError::BadArch(arch))?;
    if r.u8()? != 0 {
        return Err(ManifestError::Reserved);
    }
    let len = r.u16()? as usize;
    let label = r.take(len)?;
    if !label_ok(label) {
        return Err(ManifestError::BadLabel);
    }
    // Printable ASCII is UTF-8.
    let label = core::str::from_utf8(label).map_err(|_| ManifestError::BadLabel)?;
    Ok(Identity {
        arch,
        label: label.into(),
    })
}

/// Whether `path` sorts (by bytes) below `folder` followed by `/`, without making that string.
fn below_folder(path: &[u8], folder: &[u8]) -> bool {
    let n = path.len().min(folder.len());
    match path[..n].cmp(&folder[..n]) {
        core::cmp::Ordering::Less => true,
        core::cmp::Ordering::Greater => false,
        core::cmp::Ordering::Equal if path.len() <= folder.len() => true,
        core::cmp::Ordering::Equal => path[n] < b'/',
    }
}

fn label_ok(label: &[u8]) -> bool {
    (1..=LABEL_MAX).contains(&label.len()) && label.iter().all(|b| (0x20..=0x7e).contains(b))
}

/// `path` as a `&str` if it follows the [`Entry::path`] rules.
fn path_str(path: &[u8]) -> Option<&str> {
    let ok = (1..=PATH_MAX).contains(&path.len())
        && path.iter().all(|b| (0x20..=0x7e).contains(b))
        && path.split(|b| *b == b'/').all(|name| {
            (1..=NAME_MAX).contains(&name.len()) && !matches!(name, b"." | b".." | b".versions")
        });
    if ok {
        core::str::from_utf8(path).ok()
    } else {
        None
    }
}

/// A cursor over untrusted bytes: every read is bounds-checked.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ManifestError> {
        if n > self.0.len() {
            return Err(ManifestError::Truncated);
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, ManifestError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ManifestError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ManifestError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, ManifestError> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }
}
