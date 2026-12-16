//! Resolve a closed musl dependency graph. Only this resolver may mark
//! a dynamic set ready for launch. Origin-qualified keys are hashed too.
use super::*;
use sumi_abi::INTERP_PATH;
use sumi_elf::{ElfImage, ElfKind};

pub enum Bound<F> {
    Static(F),
    Dynamic {
        main: F,
        interpreter: F,
        libraries: BTreeMap<String, F>,
    },
}
impl<F> From<F> for Bound<F> {
    fn from(main: F) -> Self {
        Self::Static(main)
    }
}
const LOADER: &str = "lib/interpreter";
const BAD: Error = Error::Invalid("dynamic table");

impl<F: Frozen> CodeSet<F> {
    /// Relative names are below the reviewed bundle. Absolute names must
    /// be opened from the broker's sealed system image.
    pub fn resolve(
        entry: &Entry,
        main: F,
        mut open: impl FnMut(&str) -> Result<F>,
    ) -> Result<Self> {
        let path = entry.manifest.application.executable.clone();
        let head = headers(&main)?;
        let image = sumi_elf::parse_headers(&head, main.size()).map_err(|_| BAD)?;
        let Some((offset, len)) = sumi_elf::interp_range(&head, main.size()).map_err(|_| BAD)?
        else {
            return Self::verify(entry, [(path, main)]);
        };
        let mut name = vec![0; len as usize];
        main.read_exact(offset, &mut name)?;
        if name.strip_suffix(&[0]) != Some(INTERP_PATH.as_bytes()) || image.headers_vaddr.is_none()
        {
            return Err(Error::Invalid("interpreter"));
        }
        let mut pending = needed(&main, &head, &image)?;
        let loader = open(INTERP_PATH)?;
        let ld = sumi_elf::parse_headers(&headers(&loader)?, loader.size()).map_err(|_| BAD)?;
        if ld.kind != ElfKind::Dyn
            || ld.interp
            || ld
                .segments
                .iter()
                .any(|s| s.vaddr + s.memsz > sumi_abi::layout::INTERP_SPAN_MAX)
        {
            return Err(Error::Invalid("interpreter"));
        }
        let mut bytes = MAX_CODE_BYTES
            .checked_sub(main.size())
            .and_then(|b| b.checked_sub(loader.size()))
            .ok_or(Error::Limit)?;
        let mut objects = vec![(path, main), (LOADER.into(), loader)];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(name) = pending.pop() {
            // musl maps its reserved library prefixes to the interpreter.
            if [
                "libc.",
                "libpthread.",
                "librt.",
                "libm.",
                "libdl.",
                "libutil.",
                "libxnet.",
            ]
            .iter()
            .any(|p| name.starts_with(p))
                || !seen.insert(name.clone())
            {
                continue;
            }
            if objects.len() >= MAX_ITEMS {
                return Err(Error::Limit);
            }
            let (origin, file) = match open(&format!("lib/{name}")) {
                Ok(f) => ("private", f),
                Err(Error::Missing) => ("system", open(&format!("/sys/lib/{name}"))?),
                Err(e) => return Err(e),
            };
            bytes = bytes.checked_sub(file.size()).ok_or(Error::Limit)?;
            let h = headers(&file)?;
            let lib = sumi_elf::parse_library(&h, file.size()).map_err(|_| BAD)?;
            pending.extend(needed(&file, &h, &lib)?);
            objects.push((format!("lib/{origin}/{name}"), file));
        }
        let mut set = Self::verify(entry, objects)?;
        set.resolved = true;
        Ok(set)
    }

    pub fn into_bound(mut self, source: Digest, code: Digest) -> Result<Bound<F>> {
        if !self.resolved {
            return self.into_static(source, code).map(Bound::Static);
        }
        if self.source != source || self.digest != code {
            return Err(Error::Changed);
        }
        let main = self.objects.remove(&self.main).ok_or(Error::Missing)?;
        let interpreter = self.objects.remove(LOADER).ok_or(Error::Missing)?;
        let libraries = self
            .objects
            .into_iter()
            .map(|(key, f)| (key.rsplit('/').next().unwrap().to_owned(), f))
            .collect();
        Ok(Bound::Dynamic {
            main,
            interpreter,
            libraries,
        })
    }
}

// ELF64 little endian. Only called after sumi-elf validated the table.
fn word(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes[..8].try_into().unwrap())
}
fn needed(f: &impl Frozen, head: &[u8], image: &ElfImage) -> Result<Vec<String>> {
    // musl indexes an array of native Elf64_Phdr. Reject any other
    // stride, even though the kernel can inspect extended headers.
    if head[54..56] != 56u16.to_le_bytes() {
        return Err(BAD);
    }
    let headers = head[word(&head[32..]) as usize..]
        .as_chunks::<56>()
        .0
        .iter();
    if headers
        .clone()
        .filter(|p| p[..4] == 3u32.to_le_bytes())
        .count()
        != usize::from(image.interp)
    {
        return Err(Error::Invalid("multiple interpreters"));
    }
    let mut tables = headers.filter(|p| p[..4] == 2u32.to_le_bytes());
    let table = tables.next().ok_or(BAD)?;
    let offset = word(&table[8..]);
    let size = word(&table[32..]);
    let address = word(&table[16..]);
    let translate = |va: u64, n: u64| {
        image
            .segments
            .iter()
            .find_map(|s| {
                let delta = va.checked_sub(s.vaddr)?;
                if delta.checked_add(n)? <= s.filesz {
                    Some(s.file_offset + delta)
                } else {
                    None
                }
            })
            .ok_or(BAD)
    };
    if tables.next().is_some()
        || size > word(&table[40..])
        || size > 65536
        || !size.is_multiple_of(16)
        || translate(address, size)? != offset
    {
        return Err(BAD);
    }
    let mut data = vec![0; size as usize];
    f.read_exact(offset, &mut data)?;
    let (mut strings, mut len) = (None, None);
    let mut names = Vec::new();
    let mut entries = data.as_chunks::<16>().0.iter();
    loop {
        let d = entries.next().ok_or(BAD)?;
        let value = word(&d[8..]);
        match word(d) {
            0 => break,
            1 if names.len() < MAX_ITEMS => names.push(value),
            5 if strings.is_none() => strings = Some(value),
            10 if len.is_none() => len = Some(value),
            1 | 5 | 10 | 15 | 29 => return Err(BAD), // duplicate, overflow, RPATH or RUNPATH
            _ => (),
        }
    }
    let len = len.ok_or(BAD)?;
    let base = translate(strings.ok_or(BAD)?, len)?;
    names
        .into_iter()
        .map(|index| {
            let n = len.checked_sub(index).ok_or(BAD)?.min(256);
            let mut buf = vec![0; n as usize];
            f.read_exact(base + index, &mut buf)?;
            let name = std::str::from_utf8(&buf[..buf.iter().position(|&b| b == 0).ok_or(BAD)?])
                .map_err(|_| BAD)?;
            if !relative_path(name) || name.contains('/') {
                return Err(BAD);
            }
            Ok(name.to_owned())
        })
        .collect()
}
