//! Validating ELF64 (x86_64, little-endian, ET_EXEC) parser.
#![no_std]
extern crate alloc;

use alloc::vec::Vec;

pub const USER_TOP: u64 = 0x0000_8000_0000_0000;
/// Maximum number of non-empty PT_LOAD segments accepted.
pub const MAX_SEGMENTS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub vaddr: u64,
    pub memsz: u64,
    pub file_offset: u64,
    pub filesz: u64,
    pub readable: bool,
    pub writable: bool,
    pub executable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfImage {
    pub entry: u64,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfError {
    TooShort,
    TooManySegments,
    BadMagic,
    Not64Bit,
    NotLittleEndian,
    NotX86_64,
    NotExecutable,
    SegmentOutOfFile,
    SegmentOverflow,
    SegmentNotUser,
    SegmentsOverlap,
    EntryNotExecutable,
    WritableAndExecutable,
    /// The ELF header and program-header table end past [`HEADERS_MAX`].
    HeadersTooLarge,
}

const PHDR_MIN: usize = 56;
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
const PAGE: u64 = 0x1000;

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(off..off.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(off..off.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn u64_at(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(off..off.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// The size of the ELF header: [`headers_len`] reads this many bytes.
pub const EHDR_SIZE: usize = 64;
/// The most bytes the ELF header and the program-header table may take together: a table
/// ending past this is refused ([`ElfError::HeadersTooLarge`]), so a loader that reads the
/// headers on their own ([`headers_len`], [`parse_headers`]) never needs more.
pub const HEADERS_MAX: usize = 64 << 10;

/// What the ELF header says, once checked: the entry point and where the program-header table
/// lies.
struct Header {
    entry: u64,
    phoff: usize,
    phentsize: usize,
    phnum: usize,
    /// Where the table ends (`phoff + phnum * phentsize`), at most [`HEADERS_MAX`].
    table_end: usize,
}

/// Checks the ELF header in the first [`EHDR_SIZE`] bytes of `bytes`. `TooShort` for fewer
/// bytes, or a program-header entry smaller than its fields; `HeadersTooLarge` for a table
/// ending past [`HEADERS_MAX`] (or past what a `usize` holds).
fn header(bytes: &[u8]) -> Result<Header, ElfError> {
    let t = ElfError::TooShort;
    if bytes.len() < EHDR_SIZE {
        return Err(t);
    }
    if bytes[0..4] != *b"\x7fELF" {
        return Err(ElfError::BadMagic);
    }
    if bytes[4] != 2 {
        return Err(ElfError::Not64Bit);
    }
    if bytes[5] != 1 {
        return Err(ElfError::NotLittleEndian);
    }
    if u16_at(bytes, 18).ok_or(t)? != 62 {
        return Err(ElfError::NotX86_64);
    }
    if u16_at(bytes, 16).ok_or(t)? != 2 {
        return Err(ElfError::NotExecutable);
    }
    let entry = u64_at(bytes, 24).ok_or(t)?;
    let too_large = ElfError::HeadersTooLarge;
    let phoff = usize::try_from(u64_at(bytes, 32).ok_or(t)?).map_err(|_| too_large)?;
    let phentsize = usize::from(u16_at(bytes, 54).ok_or(t)?);
    let phnum = usize::from(u16_at(bytes, 56).ok_or(t)?);
    if phentsize < PHDR_MIN {
        return Err(t);
    }
    let table_end = phnum
        .checked_mul(phentsize)
        .and_then(|n| n.checked_add(phoff))
        .ok_or(too_large)?;
    if table_end > HEADERS_MAX {
        return Err(too_large);
    }
    Ok(Header {
        entry,
        phoff,
        phentsize,
        phnum,
        table_end,
    })
}

/// How many bytes from the start of the file hold the ELF header and the program-header table
/// (at least [`EHDR_SIZE`], at most [`HEADERS_MAX`]), from the file's first [`EHDR_SIZE`]
/// bytes `ehdr`: what [`parse_headers`] needs. Checks the ELF header as [`parse`] does, with
/// its errors (`TooShort` for fewer than [`EHDR_SIZE`] bytes). Never panics on any input.
pub fn headers_len(ehdr: &[u8]) -> Result<usize, ElfError> {
    Ok(header(ehdr)?.table_end.max(EHDR_SIZE))
}

/// Parse and validate an ELF64 executable. Never panics on any input.
pub fn parse(bytes: &[u8]) -> Result<ElfImage, ElfError> {
    parse_headers(bytes, bytes.len() as u64)
}

/// Parse and validate an ELF64 executable of `file_len` bytes from `head`, its first bytes:
/// at least its headers ([`headers_len`]), and at most the whole file. A segment's bytes are
/// checked against `file_len`, not against `head`, so a loader can read the headers alone and
/// then each segment's bytes from the file itself. `TooShort` if `head` (or the file) ends
/// before the headers do. Never panics on any input.
pub fn parse_headers(head: &[u8], file_len: u64) -> Result<ElfImage, ElfError> {
    let t = ElfError::TooShort;
    let Header {
        entry,
        phoff,
        phentsize,
        phnum,
        table_end,
    } = header(head)?;
    if table_end > head.len() || table_end as u64 > file_len {
        return Err(t);
    }
    let mut segments: Vec<Segment> = Vec::new();
    for i in 0..phnum {
        let p = phoff + i * phentsize;
        if u32_at(head, p).ok_or(t)? != PT_LOAD {
            continue;
        }
        let flags = u32_at(head, p + 4).ok_or(t)?;
        let file_offset = u64_at(head, p + 8).ok_or(t)?;
        let vaddr = u64_at(head, p + 16).ok_or(t)?;
        let filesz = u64_at(head, p + 32).ok_or(t)?;
        let memsz = u64_at(head, p + 40).ok_or(t)?;
        if memsz == 0 {
            continue;
        }
        if filesz > memsz {
            return Err(ElfError::SegmentOutOfFile);
        }
        let file_end = file_offset
            .checked_add(filesz)
            .ok_or(ElfError::SegmentOutOfFile)?;
        if file_end > file_len {
            return Err(ElfError::SegmentOutOfFile);
        }
        let end = vaddr.checked_add(memsz).ok_or(ElfError::SegmentOverflow)?;
        if end > USER_TOP {
            return Err(ElfError::SegmentNotUser);
        }
        if flags & PF_W != 0 && flags & PF_X != 0 {
            return Err(ElfError::WritableAndExecutable);
        }
        if segments.len() >= MAX_SEGMENTS {
            return Err(ElfError::TooManySegments);
        }
        segments.push(Segment {
            vaddr,
            memsz,
            file_offset,
            filesz,
            readable: flags & PF_R != 0,
            writable: flags & PF_W != 0,
            executable: flags & PF_X != 0,
        });
    }

    // Page ranges; end <= USER_TOP so rounding up cannot overflow.
    let pages = |s: &Segment| {
        (
            s.vaddr & !(PAGE - 1),
            (s.vaddr + s.memsz + PAGE - 1) & !(PAGE - 1),
        )
    };
    for (i, a) in segments.iter().enumerate() {
        let (a0, a1) = pages(a);
        for b in &segments[i + 1..] {
            let (b0, b1) = pages(b);
            if a0 < b1 && b0 < a1 {
                return Err(ElfError::SegmentsOverlap);
            }
        }
    }

    if !segments
        .iter()
        .any(|s| s.executable && entry >= s.vaddr && entry - s.vaddr < s.memsz)
    {
        return Err(ElfError::EntryNotExecutable);
    }
    Ok(ElfImage { entry, segments })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    const R: u32 = 4;
    const W: u32 = 2;
    const X: u32 = 1;

    struct SegSpec {
        ptype: u32,
        flags: u32,
        vaddr: u64,
        memsz: u64,
        filesz: u64,
        offset: u64,
    }

    fn load(flags: u32, vaddr: u64, memsz: u64, filesz: u64, offset: u64) -> SegSpec {
        SegSpec {
            ptype: 1,
            flags,
            vaddr,
            memsz,
            filesz,
            offset,
        }
    }

    fn build_elf(entry: u64, segs: &[SegSpec]) -> Vec<u8> {
        let mut b = vec![0u8; 64 + 56 * segs.len()];
        b[0..4].copy_from_slice(b"\x7fELF");
        b[4] = 2;
        b[5] = 1;
        b[6] = 1;
        b[16..18].copy_from_slice(&2u16.to_le_bytes());
        b[18..20].copy_from_slice(&62u16.to_le_bytes());
        b[20..24].copy_from_slice(&1u32.to_le_bytes());
        b[24..32].copy_from_slice(&entry.to_le_bytes());
        b[32..40].copy_from_slice(&64u64.to_le_bytes());
        b[52..54].copy_from_slice(&64u16.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        b[56..58].copy_from_slice(&(segs.len() as u16).to_le_bytes());
        for (i, s) in segs.iter().enumerate() {
            let p = 64 + 56 * i;
            b[p..p + 4].copy_from_slice(&s.ptype.to_le_bytes());
            b[p + 4..p + 8].copy_from_slice(&s.flags.to_le_bytes());
            b[p + 8..p + 16].copy_from_slice(&s.offset.to_le_bytes());
            b[p + 16..p + 24].copy_from_slice(&s.vaddr.to_le_bytes());
            b[p + 24..p + 32].copy_from_slice(&s.vaddr.to_le_bytes());
            b[p + 32..p + 40].copy_from_slice(&s.filesz.to_le_bytes());
            b[p + 40..p + 48].copy_from_slice(&s.memsz.to_le_bytes());
            b[p + 48..p + 56].copy_from_slice(&0x1000u64.to_le_bytes());
        }
        b.resize(0x400, 0);
        b
    }

    fn valid() -> Vec<u8> {
        build_elf(
            0x40_0000,
            &[
                load(R | X, 0x40_0000, 0x1000, 0x200, 0x200),
                load(R | W, 0x40_1000, 0x2000, 0x100, 0x300),
            ],
        )
    }

    #[test]
    fn parses_valid_image() {
        let img = parse(&valid()).unwrap();
        assert_eq!(img.entry, 0x40_0000);
        assert_eq!(img.segments.len(), 2);
        assert_eq!(
            img.segments[0],
            Segment {
                vaddr: 0x40_0000,
                memsz: 0x1000,
                file_offset: 0x200,
                filesz: 0x200,
                readable: true,
                writable: false,
                executable: true
            }
        );
        assert!(img.segments[1].writable && !img.segments[1].executable);
    }

    #[test]
    fn skips_non_load_and_empty() {
        let mut s = vec![SegSpec {
            ptype: 6,
            ..load(R, 0, 0x10, 0, 0)
        }];
        s.push(load(R | X, 0x40_0000, 0x1000, 0, 0));
        s.push(load(R, 0x40_0000, 0, 0, 0));
        let img = parse(&build_elf(0x40_0000, &s)).unwrap();
        assert_eq!(img.segments.len(), 1);
    }

    #[test]
    fn rejects_short() {
        assert_eq!(parse(&[]), Err(ElfError::TooShort));
        assert_eq!(parse(&valid()[..63]), Err(ElfError::TooShort));
        assert_eq!(parse(&valid()[..64 + 56]), Err(ElfError::TooShort));
    }

    #[test]
    fn rejects_header_fields() {
        let mut b = valid();
        b[0] = 0;
        assert_eq!(parse(&b), Err(ElfError::BadMagic));
        let mut b = valid();
        b[4] = 1;
        assert_eq!(parse(&b), Err(ElfError::Not64Bit));
        let mut b = valid();
        b[5] = 2;
        assert_eq!(parse(&b), Err(ElfError::NotLittleEndian));
        let mut b = valid();
        b[18] = 3;
        assert_eq!(parse(&b), Err(ElfError::NotX86_64));
        let mut b = valid();
        b[16] = 3;
        assert_eq!(parse(&b), Err(ElfError::NotExecutable));
        let mut b = valid();
        b[54] = 55;
        assert_eq!(parse(&b), Err(ElfError::TooShort));
    }

    #[test]
    fn rejects_wrong_machine() {
        let mut b = valid();
        b[18..20].copy_from_slice(&183u16.to_le_bytes());
        assert_eq!(parse(&b), Err(ElfError::NotX86_64));
    }

    #[test]
    fn rejects_segment_beyond_file() {
        let b = build_elf(0x40_0000, &[load(R | X, 0x40_0000, 0x1000, 0x1000, 0x200)]);
        assert_eq!(parse(&b), Err(ElfError::SegmentOutOfFile));
        let b = build_elf(0x40_0000, &[load(R | X, 0x40_0000, 0x1000, 0x10, u64::MAX)]);
        assert_eq!(parse(&b), Err(ElfError::SegmentOutOfFile));
        let b = build_elf(0x40_0000, &[load(R | X, 0x40_0000, 0x10, 0x20, 0x200)]);
        assert_eq!(parse(&b), Err(ElfError::SegmentOutOfFile));
    }

    #[test]
    fn rejects_vaddr_overflow() {
        let b = build_elf(0, &[load(R | X, u64::MAX - 10, 0x1000, 0, 0)]);
        assert_eq!(parse(&b), Err(ElfError::SegmentOverflow));
    }

    #[test]
    fn rejects_kernel_half() {
        let b = build_elf(0, &[load(R | X, 0xffff_8000_0000_0000, 0x1000, 0, 0)]);
        assert_eq!(parse(&b), Err(ElfError::SegmentNotUser));
        let b = build_elf(0, &[load(R | X, USER_TOP - 0x1000, 0x1001, 0, 0)]);
        assert_eq!(parse(&b), Err(ElfError::SegmentNotUser));
    }

    #[test]
    fn rejects_overlap() {
        let b = build_elf(
            0x40_0000,
            &[
                load(R | X, 0x40_0000, 0x1000, 0, 0),
                load(R | W, 0x40_0800, 0x100, 0, 0),
            ],
        );
        assert_eq!(parse(&b), Err(ElfError::SegmentsOverlap));
        // No byte overlap, but a shared page.
        let b = build_elf(
            0x40_0000,
            &[
                load(R | X, 0x40_0000, 0x800, 0, 0),
                load(R, 0x40_0800, 0x100, 0, 0),
            ],
        );
        assert_eq!(parse(&b), Err(ElfError::SegmentsOverlap));
    }

    fn many(n: u64) -> Vec<u8> {
        let segs: Vec<SegSpec> = (0..n)
            .map(|i| load(R | X, 0x40_0000 + i * 0x1000, 0x1000, 0, 0))
            .collect();
        build_elf(0x40_0000, &segs)
    }

    #[test]
    fn rejects_too_many_segments() {
        assert_eq!(
            parse(&many(MAX_SEGMENTS as u64)).unwrap().segments.len(),
            16
        );
        assert_eq!(
            parse(&many(MAX_SEGMENTS as u64 + 1)),
            Err(ElfError::TooManySegments)
        );
    }

    #[test]
    fn accepts_segment_ending_at_user_top() {
        let b = build_elf(
            USER_TOP - 0x1000,
            &[load(R | X, USER_TOP - 0x1000, 0x1000, 0, 0)],
        );
        assert_eq!(parse(&b).unwrap().segments.len(), 1);
    }

    #[test]
    fn never_panics_on_hostile_header() {
        let base = valid();
        let len = base.len() as u64;
        for v in [u64::MAX, len - 1, len, 0x8000_0000_0000_0000] {
            let mut b = base.clone();
            b[32..40].copy_from_slice(&v.to_le_bytes());
            let _ = parse(&b);
        }
        for (off, w) in [(54usize, 2usize), (56, 2)] {
            let mut b = base.clone();
            b[off..off + w].copy_from_slice(&0xffffu16.to_le_bytes());
            let _ = parse(&b);
        }
        for field in [8usize, 16, 32, 40] {
            let mut b = base.clone();
            b[64 + field..64 + field + 8].copy_from_slice(&u64::MAX.to_le_bytes());
            let _ = parse(&b);
        }
        for i in 0..64 + 56 * 2 {
            for v in [0x00u8, 0xff, 0x80] {
                let mut b = base.clone();
                b[i] = v;
                let _ = parse(&b);
            }
        }
    }

    #[test]
    fn rejects_wx() {
        let b = build_elf(0x40_0000, &[load(R | W | X, 0x40_0000, 0x1000, 0, 0)]);
        assert_eq!(parse(&b), Err(ElfError::WritableAndExecutable));
    }

    #[test]
    fn rejects_entry_outside_exec() {
        let mut b = valid();
        b[24..32].copy_from_slice(&0x40_1000u64.to_le_bytes());
        assert_eq!(parse(&b), Err(ElfError::EntryNotExecutable));
        let mut b2 = valid();
        b2[24..32].copy_from_slice(&0x10_0000u64.to_le_bytes());
        assert_eq!(parse(&b2), Err(ElfError::EntryNotExecutable));
    }

    #[test]
    fn never_panics_on_truncation() {
        let b = valid();
        for n in 0..=b.len() {
            let _ = parse(&b[..n]);
        }
    }

    #[test]
    fn headers_alone_parse_as_the_whole_file() {
        for b in [valid(), many(MAX_SEGMENTS as u64)] {
            let n = headers_len(&b[..64]).unwrap();
            assert_eq!(n, 64 + 56 * parse(&b).unwrap().segments.len());
            assert_eq!(parse_headers(&b[..n], b.len() as u64), parse(&b));
            // More bytes than the headers change nothing.
            assert_eq!(parse_headers(&b[..n + 10], b.len() as u64), parse(&b));
        }
    }

    #[test]
    fn headers_len_counts_the_elf_header_too() {
        // A table that starts inside the ELF header still needs all 64 bytes of it.
        let mut b = valid();
        b[32..40].copy_from_slice(&0u64.to_le_bytes());
        b[56..58].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(headers_len(&b[..64]), Ok(64));
        // No table at all.
        b[56..58].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(headers_len(&b[..64]), Ok(64));
    }

    #[test]
    fn headers_need_their_bytes() {
        let b = valid();
        let n = headers_len(&b[..64]).unwrap();
        assert_eq!(
            parse_headers(&b[..n - 1], b.len() as u64),
            Err(ElfError::TooShort)
        );
        // A file shorter than its own headers.
        assert_eq!(
            parse_headers(&b[..n], n as u64 - 1),
            Err(ElfError::TooShort)
        );
    }

    #[test]
    fn segment_past_the_file_length_is_refused() {
        // The segment's bytes lie past the headers, so only `file_len` can say they are there.
        let b = build_elf(0x40_0000, &[load(R | X, 0x40_0000, 0x1000, 0x100, 0x300)]);
        let n = headers_len(&b[..64]).unwrap();
        assert!(n < 0x300);
        assert!(parse_headers(&b[..n], 0x400).is_ok());
        assert!(parse_headers(&b[..n], 0x300 + 0x100).is_ok());
        assert_eq!(
            parse_headers(&b[..n], 0x300 + 0xff),
            Err(ElfError::SegmentOutOfFile)
        );
        // Past `head`, inside `file_len`: fine.
        assert!(parse_headers(&b[..n], u64::MAX).is_ok());
    }

    #[test]
    fn header_table_over_the_cap_is_refused() {
        let mut b = valid();
        // Two entries ending exactly at the cap: allowed by the cap (then too short here).
        let phoff = (HEADERS_MAX - 2 * 56) as u64;
        b[32..40].copy_from_slice(&phoff.to_le_bytes());
        assert_eq!(headers_len(&b[..64]), Ok(HEADERS_MAX));
        assert_eq!(parse(&b), Err(ElfError::TooShort));
        // One byte further: refused, whatever the file holds.
        b[32..40].copy_from_slice(&(phoff + 1).to_le_bytes());
        assert_eq!(headers_len(&b[..64]), Err(ElfError::HeadersTooLarge));
        assert_eq!(parse(&b), Err(ElfError::HeadersTooLarge));
        let mut big = b.clone();
        big.resize(HEADERS_MAX + 4096, 0);
        assert_eq!(parse(&big), Err(ElfError::HeadersTooLarge));
        // A huge table from offset 64.
        let mut b = valid();
        b[56..58].copy_from_slice(&0xffffu16.to_le_bytes());
        assert_eq!(headers_len(&b[..64]), Err(ElfError::HeadersTooLarge));
        // An offset that overflows.
        let mut b = valid();
        b[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(headers_len(&b[..64]).is_err());
    }

    #[test]
    fn headers_len_never_panics_on_short_input() {
        let b = valid();
        for n in 0..64 {
            assert_eq!(headers_len(&b[..n]), Err(ElfError::TooShort));
        }
    }

    #[test]
    fn headers_len_checks_the_elf_header() {
        let mut b = valid();
        b[0] = 0;
        assert_eq!(headers_len(&b[..64]), Err(ElfError::BadMagic));
        let mut b = valid();
        b[18] = 3;
        assert_eq!(headers_len(&b[..64]), Err(ElfError::NotX86_64));
        let mut b = valid();
        b[54] = 55;
        assert_eq!(headers_len(&b[..64]), Err(ElfError::TooShort));
    }

    #[test]
    fn parse_headers_never_panics_on_hostile_lengths() {
        let b = valid();
        for n in 0..=b.len() {
            for file_len in [0, 63, 64, n as u64, b.len() as u64, u64::MAX] {
                let _ = parse_headers(&b[..n], file_len);
            }
        }
    }
}
