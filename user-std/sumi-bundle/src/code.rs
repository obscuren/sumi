//! Bind the reviewed manifest and approved runtime objects to one launch.
//! The caller keeps each original immutable handle until process creation.
use crate::{Error, MAX_ITEMS, Result, catalogue::Entry, relative_path};
use std::collections::BTreeMap;
mod runtime;
pub use runtime::Bound;
pub type Digest = [u8; 32];
pub const MAX_CODE_BYTES: u64 = 32 << 20;
const BLOCK: usize = 16384;
/// Only implement for immutable objects whose bytes are later loaded.
/// A mutable file descriptor is not a frozen executable.
pub trait Frozen {
    fn size(&self) -> u64;
    fn read_exact(&self, offset: u64, buf: &mut [u8]) -> Result<()>;
}
impl Frozen for Box<[u8]> {
    fn size(&self) -> u64 {
        self.len() as u64
    }
    fn read_exact(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let start = usize::try_from(offset).map_err(|_| Error::Limit)?;
        let end = start.checked_add(buf.len()).ok_or(Error::Limit)?;
        buf.copy_from_slice(self.get(start..end).ok_or(Error::Changed)?);
        Ok(())
    }
}
pub struct CodeSet<F> {
    main: String,
    objects: BTreeMap<String, F>,
    digest: Digest,
    source: Digest,
    dynamic: bool,
    resolved: bool,
}
/// Whether the icon that the manifest names is there, which `open` finds out. An
/// app is installed by copying it, so this catches some starts in the middle of a
/// copy. It does not catch an icon that is still empty, or other resources that
/// are still missing.
pub fn icon_present(entry: &Entry, open: impl FnOnce(&str) -> Result<()>) -> Result<()> {
    entry
        .manifest
        .application
        .icon
        .as_deref()
        .map_or(Ok(()), open)
}
fn append(h: &mut blake3::Hasher, part: &[u8]) {
    h.update(&(part.len() as u64).to_le_bytes());
    h.update(part);
}
fn headers<F: Frozen>(f: &F) -> Result<Vec<u8>> {
    let mut header = [0; 64];
    f.read_exact(0, &mut header)?;
    let length = sumi_elf::headers_len(&header).map_err(|_| Error::Invalid("ELF header"))?;
    if length > 64 * 1024 || length as u64 > f.size() {
        return Err(Error::Invalid("ELF table"));
    }
    let mut bytes = vec![0; length];
    f.read_exact(0, &mut bytes)?;
    Ok(bytes)
}
impl<F: Frozen> CodeSet<F> {
    pub fn verify(entry: &Entry, objects: impl IntoIterator<Item = (String, F)>) -> Result<Self> {
        let main = entry.manifest.application.executable.clone();
        let mut sorted = BTreeMap::new();
        let mut budget = MAX_CODE_BYTES;
        for (path, object) in objects {
            if sorted.len() >= MAX_ITEMS {
                return Err(Error::Limit);
            }
            if !relative_path(&path)
                || path != main && !path.starts_with("lib/")
                || sorted.contains_key(&path)
            {
                return Err(Error::Invalid("code set"));
            }
            budget = budget.checked_sub(object.size()).ok_or(Error::Limit)?;
            sorted.insert(path, object);
        }
        if !sorted.contains_key(&main) {
            return Err(Error::Missing);
        }
        let mut hasher = blake3::Hasher::new_derive_key("org.sumi.sab.code.v1");
        append(&mut hasher, main.as_bytes());
        let mut block = vec![0; BLOCK];
        let mut dynamic = false;
        for (path, f) in &sorted {
            let head = headers(f)?;
            let parse = if path == &main {
                sumi_elf::parse_headers
            } else {
                sumi_elf::parse_library
            };
            let interp = parse(&head, f.size())
                .map_err(|_| Error::Invalid("ELF image"))?
                .interp;
            if path == &main {
                dynamic = interp
            } else if interp {
                return Err(Error::Invalid("library interpreter"));
            }
            append(&mut hasher, path.as_bytes());
            let len = f.size();
            hasher.update(&len.to_le_bytes());
            let mut offset = 0;
            while offset < len {
                let n = (len - offset).min(BLOCK as u64) as usize;
                f.read_exact(offset, &mut block[..n])?;
                hasher.update(&block[..n]);
                offset += n as u64;
            }
        }
        Ok(Self {
            main,
            objects: sorted,
            source: entry.source,
            digest: *hasher.finalize().as_bytes(),
            dynamic,
            resolved: false,
        })
    }
    pub fn source(&self) -> Digest {
        self.source
    }
    pub fn digest(&self) -> Digest {
        self.digest
    }
    pub fn requires_loader(&self) -> bool {
        self.dynamic || self.objects.len() != 1
    }
    /// Extract only the exact, static, reviewed program. An interpreter or
    /// additional executable objects require a bound loader namespace first.
    pub fn into_static(mut self, source: Digest, code: Digest) -> Result<F> {
        if self.source != source || self.digest != code {
            return Err(Error::Changed);
        }
        if self.requires_loader() {
            return Err(Error::Unsupported("sealed runtime".into()));
        }
        self.objects.remove(&self.main).ok_or(Error::Missing)
    }
}
