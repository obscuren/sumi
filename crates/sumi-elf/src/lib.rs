//! Validating ELF64 (x86_64, little-endian) parser for the two kinds of program file Sumi
//! runs: position-independent (`ET_DYN`, what Sumi builds) and fixed-address (`ET_EXEC`).
//!
//! The same headers that give the segments also give the file's kind ([`ElfKind`]), the
//! size it asks for its main stack (`PT_GNU_STACK`, [`main_stack_size`]) and two refusals:
//! a file that needs an interpreter (`PT_INTERP`: shared libraries, phase 7.7) and a file
//! that asks for a stack over the most a stack may be. [`ElfError`]'s `Display` is the text
//! a person reads after the program's name.
//!
//! [`reloc`] is the other half of position independence: the relocator a program's own start
//! code runs on itself.
#![no_std]
extern crate alloc;

pub mod reloc;

use alloc::vec::Vec;
use core::fmt;

use sumi_abi::layout::{STACK_DEFAULT, STACK_MAX, STACK_MIN};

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

/// Which kind of program file an image is (`e_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfKind {
    /// A fixed-address file (`ET_EXEC`): its addresses are the ones it is loaded at.
    Exec,
    /// A position-independent file (`ET_DYN`): its addresses count from 0, and whoever loads
    /// it adds the base it chose to each segment and to the entry point.
    Dyn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfImage {
    /// The entry point, as the file gives it (a [`ElfKind::Dyn`] file's counts from 0).
    pub entry: u64,
    /// The non-empty `PT_LOAD` segments, as the file gives them.
    pub segments: Vec<Segment>,
    pub kind: ElfKind,
    /// The main stack the file asks for in bytes (`PT_GNU_STACK`'s size in memory), at most
    /// `sumi_abi::layout::STACK_MAX`; `None` if it has no such header or the size is 0. If
    /// several headers name a size, the last one counts. The header's execute flag is
    /// ignored: a stack is never executable. See [`main_stack_size`].
    pub stack_size: Option<u64>,
}

/// The size of the main stack a program made from `image` gets: what its file asks for
/// (`image.stack_size`) rounded up to whole pages and raised to
/// `sumi_abi::layout::STACK_MIN`, or `STACK_DEFAULT` if it asks for nothing. Always whole
/// pages, from `STACK_MIN` to `STACK_MAX` ([`parse`] refuses a file that asks for more).
pub fn main_stack_size(image: &ElfImage) -> u64 {
    stack_size_for(image.stack_size)
}

/// [`main_stack_size`] of what a file asks for (`ElfImage::stack_size`).
fn stack_size_for(asked: Option<u64>) -> u64 {
    match asked {
        None => STACK_DEFAULT,
        // At most `STACK_MAX`, so rounding up cannot overflow.
        Some(asked) => asked.next_multiple_of(PAGE).clamp(STACK_MIN, STACK_MAX),
    }
}

/// The size of the main stack of a program whose file begins with `head` (its ELF header and
/// program-header table: [`headers_len`] bytes or more): [`main_stack_size`] of what
/// [`parse_headers`] reads there, without the list of segments. `None` if `head` is not such
/// headers, or asks for more than a stack may be: a file the kernel would not have started.
/// Never panics on any input.
pub fn main_stack_size_in(head: &[u8]) -> Option<u64> {
    let Header {
        phoff,
        phentsize,
        phnum,
        table_end,
        ..
    } = header(head).ok()?;
    if table_end > head.len() {
        return None;
    }
    let mut asked = None;
    for i in 0..phnum {
        let p = phoff + i * phentsize;
        if u32_at(head, p)? == PT_GNU_STACK {
            match u64_at(head, p + 40)? {
                0 => {}
                size if size > STACK_MAX => return None,
                size => asked = Some(size),
            }
        }
    }
    Some(stack_size_for(asked))
}

/// The size of the main stack the kernel gave a running program, read from the program's own
/// headers in memory ([`main_stack_size_in`]): the stack is that many bytes, ending at the
/// address the program was entered with in its stack pointer. `None` if no headers are
/// there (`ehdr` is null: a file linked without them in its first segment).
///
/// # Safety
/// `ehdr` is null, or the address the running program's file was loaded at (the linker's
/// `__ehdr_start`), with the file's ELF header and program-header table mapped readable
/// from there, as Sumi's linker scripts place them (`SIZEOF_HEADERS` starts the first
/// segment).
pub unsafe fn own_main_stack_size(ehdr: *const u8) -> Option<u64> {
    if ehdr.is_null() {
        return None;
    }
    // SAFETY: the caller's contract: the ELF header's 64 bytes are mapped readable there,
    // and nothing writes them.
    let len = headers_len(unsafe { core::slice::from_raw_parts(ehdr, EHDR_SIZE) }).ok()?;
    // SAFETY: as above, for the header and the table it names (`len` bytes, at most
    // `HEADERS_MAX`), which the first segment holds.
    main_stack_size_in(unsafe { core::slice::from_raw_parts(ehdr, len) })
}

/// The run a file's linker marked read-only after relocation (`PT_GNU_RELRO`), from the
/// file's first bytes `head` (its ELF header and program-header table: [`headers_len`] bytes
/// or more): the file's kind, the run's address as the file gives it and its size in memory.
/// The first such header counts. `None` if `head` is not such headers or has no such header.
/// Never panics on any input.
pub(crate) fn relro_run(head: &[u8]) -> Option<(ElfKind, u64, u64)> {
    let Header {
        kind,
        phoff,
        phentsize,
        phnum,
        table_end,
        ..
    } = header(head).ok()?;
    if table_end > head.len() {
        return None;
    }
    (0..phnum)
        .map(|i| phoff + i * phentsize)
        .find(|&p| u32_at(head, p) == Some(PT_GNU_RELRO))
        .and_then(|p| Some((kind, u64_at(head, p + 16)?, u64_at(head, p + 40)?)))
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
    /// The file names an interpreter (a `PT_INTERP` header): it needs shared libraries,
    /// which Sumi does not load yet.
    NeedsInterpreter,
    /// The file asks for a main stack of `asked` bytes (`PT_GNU_STACK`), more than
    /// `sumi_abi::layout::STACK_MAX`. Such a file does not start; the size is never clamped.
    StackTooLarge {
        asked: u64,
    },
}

/// A size as a person reads it: whole GiB for a multiple of 1 GiB, else MiB rounded up.
struct Size(u64);

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const MIB: u64 = 1 << 20;
        const GIB: u64 = 1 << 30;
        if self.0 != 0 && self.0.is_multiple_of(GIB) {
            write!(f, "{} GiB", self.0 / GIB)
        } else {
            write!(f, "{} MiB", self.0.div_ceil(MIB))
        }
    }
}

/// Why a file is not a program Sumi runs, as a person reads it after the program's name
/// (`<name>: needs shared libraries (phase 7.7)`): one line, no full stop.
impl fmt::Display for ElfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match *self {
            ElfError::TooShort => "is too short to be a program",
            ElfError::TooManySegments => {
                return write!(f, "has more than {MAX_SEGMENTS} segments");
            }
            ElfError::BadMagic => "is not a program (no ELF header)",
            ElfError::Not64Bit => "is not a 64-bit program",
            ElfError::NotLittleEndian => "is not a little-endian program",
            ElfError::NotX86_64 => "is not built for x86_64",
            ElfError::NotExecutable => "is not an executable file",
            ElfError::SegmentOutOfFile => "has a segment that reaches past the end of the file",
            ElfError::SegmentOverflow => "has a segment whose address overflows",
            ElfError::SegmentNotUser => "has a segment outside the addresses a program may use",
            ElfError::SegmentsOverlap => "has two segments that share a page",
            ElfError::EntryNotExecutable => "starts outside its executable code",
            ElfError::WritableAndExecutable => "has a segment that is both writable and executable",
            ElfError::HeadersTooLarge => {
                return write!(f, "has headers larger than {} KiB", HEADERS_MAX >> 10);
            }
            ElfError::NeedsInterpreter => "needs shared libraries (phase 7.7)",
            ElfError::StackTooLarge { asked } => {
                return write!(
                    f,
                    "asks for a {} stack; the most is {}",
                    Size(asked),
                    Size(STACK_MAX)
                );
            }
        })
    }
}

const PHDR_MIN: usize = 56;
const PT_LOAD: u32 = 1;
/// A program header naming the file's interpreter (its run-time linker).
const PT_INTERP: u32 = 3;
/// A program header whose size in memory is the main stack the file asks for.
const PT_GNU_STACK: u32 = 0x6474_e551;
/// The run the linker marks read-only after relocation ([`reloc::relro_pages`]).
const PT_GNU_RELRO: u32 = 0x6474_e552;
/// `e_type`: a fixed-address executable.
const ET_EXEC: u16 = 2;
/// `e_type`: a position-independent executable (or a shared object).
const ET_DYN: u16 = 3;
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

/// What the ELF header says, once checked: the file's kind, the entry point and where the
/// program-header table lies.
struct Header {
    kind: ElfKind,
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
    let kind = match u16_at(bytes, 16).ok_or(t)? {
        ET_EXEC => ElfKind::Exec,
        ET_DYN => ElfKind::Dyn,
        _ => return Err(ElfError::NotExecutable),
    };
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
        kind,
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

/// Parse and validate an ELF64 executable of either kind ([`ElfKind`]). Never panics on any
/// input.
pub fn parse(bytes: &[u8]) -> Result<ElfImage, ElfError> {
    parse_headers(bytes, bytes.len() as u64)
}

/// Parse and validate an ELF64 executable of `file_len` bytes from `head`, its first bytes:
/// at least its headers ([`headers_len`]), and at most the whole file. A segment's bytes are
/// checked against `file_len`, not against `head`, so a loader can read the headers alone and
/// then each segment's bytes from the file itself. `TooShort` if `head` (or the file) ends
/// before the headers do. Never panics on any input.
///
/// The program headers are read in the file's order, and the first one that is wrong gives
/// the error: a `PT_INTERP` header is `NeedsInterpreter`, a `PT_GNU_STACK` header with a
/// size over `sumi_abi::layout::STACK_MAX` is `StackTooLarge`, wherever they stand. A
/// position-independent file is checked as a fixed-address one is, on the addresses the file
/// gives (they count from 0); the loader adds its base and checks the sum.
pub fn parse_headers(head: &[u8], file_len: u64) -> Result<ElfImage, ElfError> {
    let t = ElfError::TooShort;
    let Header {
        kind,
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
    let mut stack_size = None;
    for i in 0..phnum {
        let p = phoff + i * phentsize;
        match u32_at(head, p).ok_or(t)? {
            PT_LOAD => {}
            PT_INTERP => return Err(ElfError::NeedsInterpreter),
            PT_GNU_STACK => {
                // Only the size is read; the flags (an executable stack) are ignored.
                let asked = u64_at(head, p + 40).ok_or(t)?;
                if asked > STACK_MAX {
                    return Err(ElfError::StackTooLarge { asked });
                }
                if asked != 0 {
                    stack_size = Some(asked);
                }
                continue;
            }
            _ => continue,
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
    Ok(ElfImage {
        entry,
        segments,
        kind,
        stack_size,
    })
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
        build_typed(2, entry, segs)
    }

    /// As [`build_elf`], for a position-independent file (`ET_DYN`).
    fn build_dyn(entry: u64, segs: &[SegSpec]) -> Vec<u8> {
        build_typed(3, entry, segs)
    }

    /// A header that is no `PT_LOAD`: only its type, flags and size in memory matter.
    fn other(ptype: u32, flags: u32, memsz: u64) -> SegSpec {
        SegSpec {
            ptype,
            flags,
            vaddr: 0,
            memsz,
            filesz: 0,
            offset: 0,
        }
    }

    const INTERP: u32 = 3;
    const NOTE: u32 = 4;
    const GNU_STACK: u32 = 0x6474_e551;

    fn build_typed(e_type: u16, entry: u64, segs: &[SegSpec]) -> Vec<u8> {
        let mut b = vec![0u8; 64 + 56 * segs.len()];
        b[0..4].copy_from_slice(b"\x7fELF");
        b[4] = 2;
        b[5] = 1;
        b[6] = 1;
        b[16..18].copy_from_slice(&e_type.to_le_bytes());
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
        b[16] = 4;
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

    /// A position-independent image: its addresses count from 0, the headers' page first.
    fn valid_dyn(extra: &[(u32, u32, u64)]) -> Vec<u8> {
        let mut segs = vec![
            load(R, 0, 0x400, 0x200, 0),
            load(R | X, 0x1000, 0x1000, 0x200, 0x200),
            load(R | W, 0x2000, 0x2000, 0x100, 0x300),
        ];
        segs.extend(extra.iter().map(|&(t, f, m)| other(t, f, m)));
        build_dyn(0x1000, &segs)
    }

    #[test]
    fn dyn_image_parses() {
        let img = parse(&valid_dyn(&[])).unwrap();
        assert_eq!(img.kind, ElfKind::Dyn);
        assert_eq!(img.entry, 0x1000);
        assert_eq!(img.segments.len(), 3);
        assert_eq!(img.segments[0].vaddr, 0);
        assert_eq!(img.stack_size, None);
        // The checks are the same as for a fixed-address file.
        let b = build_dyn(0x1000, &[load(R | W | X, 0x1000, 0x1000, 0, 0)]);
        assert_eq!(parse(&b), Err(ElfError::WritableAndExecutable));
        let b = build_dyn(0x3000, &[load(R | X, 0x1000, 0x1000, 0, 0)]);
        assert_eq!(parse(&b), Err(ElfError::EntryNotExecutable));
        let b = build_dyn(
            0x1000,
            &[load(R, 0, 0x1001, 0, 0), load(R | X, 0x1000, 0x1000, 0, 0)],
        );
        assert_eq!(parse(&b), Err(ElfError::SegmentsOverlap));
    }

    #[test]
    fn exec_image_parses() {
        let img = parse(&valid()).unwrap();
        assert_eq!(img.kind, ElfKind::Exec);
        assert_eq!(img.stack_size, None);
    }

    #[test]
    fn other_types_refused() {
        // ET_NONE, ET_REL, ET_CORE, and the ranges above them.
        for e_type in [0u16, 1, 4, 5, 0xfe00, 0xffff] {
            let mut b = valid();
            b[16..18].copy_from_slice(&e_type.to_le_bytes());
            assert_eq!(parse(&b), Err(ElfError::NotExecutable), "{e_type}");
            assert_eq!(
                headers_len(&b[..64]),
                Err(ElfError::NotExecutable),
                "{e_type}"
            );
        }
    }

    #[test]
    fn interp_refused() {
        // Wherever the header is, and whatever else the file holds.
        assert_eq!(
            parse(&valid_dyn(&[(INTERP, R, 0x1c)])),
            Err(ElfError::NeedsInterpreter)
        );
        let b = build_elf(
            0x40_0000,
            &[
                other(INTERP, R, 0),
                load(R | X, 0x40_0000, 0x1000, 0x200, 0x200),
            ],
        );
        assert_eq!(parse(&b), Err(ElfError::NeedsInterpreter));
        // Any other header type is skipped, as before.
        assert!(parse(&valid_dyn(&[(NOTE, R, 0x1c)])).is_ok());
    }

    #[test]
    fn gnu_stack_size_read() {
        for size in [1u64, 4096, 16 << 10, 1 << 20, 8 << 20, 256 << 20] {
            let img = parse(&valid_dyn(&[(GNU_STACK, R | W, size)])).unwrap();
            assert_eq!(img.stack_size, Some(size));
        }
        // A fixed-address file's too.
        let b = build_elf(
            0x40_0000,
            &[
                load(R | X, 0x40_0000, 0x1000, 0x200, 0x200),
                other(GNU_STACK, R | W, 1 << 20),
            ],
        );
        assert_eq!(parse(&b).unwrap().stack_size, Some(1 << 20));
        // The execute flag is ignored: a stack is never executable, and the file still
        // loads.
        let img = parse(&valid_dyn(&[(GNU_STACK, R | W | X, 1 << 20)])).unwrap();
        assert_eq!(img.stack_size, Some(1 << 20));
        assert_eq!(img.segments.len(), 3);
        // The header takes no segment slot and is no segment.
        let img = parse(&valid_dyn(&[(GNU_STACK, R | W, 4096)])).unwrap();
        assert_eq!(img.segments.len(), 3);
    }

    #[test]
    fn gnu_stack_zero_is_default() {
        let img = parse(&valid_dyn(&[(GNU_STACK, R | W, 0)])).unwrap();
        assert_eq!(img.stack_size, None);
        assert_eq!(main_stack_size(&img), 8 << 20);
        let img = parse(&valid_dyn(&[])).unwrap();
        assert_eq!(main_stack_size(&img), 8 << 20);
        assert_eq!(main_stack_size(&parse(&valid()).unwrap()), 8 << 20);
    }

    #[test]
    fn stack_over_the_most_refused() {
        assert_eq!(
            parse(&valid_dyn(&[(GNU_STACK, R | W, 300 << 20)])),
            Err(ElfError::StackTooLarge { asked: 300 << 20 })
        );
        // One byte over the most is over; the most itself is not.
        assert_eq!(
            parse(&valid_dyn(&[(GNU_STACK, R | W, (256 << 20) + 1)])),
            Err(ElfError::StackTooLarge {
                asked: (256 << 20) + 1
            })
        );
        assert!(parse(&valid_dyn(&[(GNU_STACK, R | W, 256 << 20)])).is_ok());
        assert_eq!(
            parse(&valid_dyn(&[(GNU_STACK, R | W, u64::MAX)])),
            Err(ElfError::StackTooLarge { asked: u64::MAX })
        );
        // Never clamped: with two headers, one over the most refuses the file.
        assert_eq!(
            parse(&valid_dyn(&[
                (GNU_STACK, R | W, 1 << 30),
                (GNU_STACK, R | W, 4096)
            ])),
            Err(ElfError::StackTooLarge { asked: 1 << 30 })
        );
        // The last header that names a size counts.
        let img = parse(&valid_dyn(&[
            (GNU_STACK, R | W, 1 << 20),
            (GNU_STACK, R | W, 2 << 20),
            (GNU_STACK, R | W, 0),
        ]))
        .unwrap();
        assert_eq!(img.stack_size, Some(2 << 20));
    }

    #[test]
    fn small_stack_raised() {
        let img = parse(&valid_dyn(&[(GNU_STACK, R | W, 16 << 10)])).unwrap();
        assert_eq!(img.stack_size, Some(16 << 10));
        assert_eq!(main_stack_size(&img), 64 << 10);
        // Rounded up to whole pages, never below the least or above the most.
        for (asked, size) in [
            (1u64, 64 << 10),
            ((64 << 10) - 1, 64 << 10),
            (64 << 10, 64 << 10),
            ((64 << 10) + 1, (64 << 10) + 4096),
            (1 << 20, 1 << 20),
            ((256 << 20) - 1, 256 << 20),
            (256 << 20, 256 << 20),
        ] {
            let img = parse(&valid_dyn(&[(GNU_STACK, R | W, asked)])).unwrap();
            assert_eq!(main_stack_size(&img), size, "{asked}");
        }
    }

    #[test]
    fn stack_size_from_headers_alone() {
        // What a running program reads from its own headers is what the loader gave it.
        for extra in [
            vec![],
            vec![(GNU_STACK, R | W, 0)],
            vec![(GNU_STACK, R | W, 1)],
            vec![(GNU_STACK, R | W, 16 << 10)],
            vec![(GNU_STACK, R | W | X, (64 << 10) + 1)],
            vec![(GNU_STACK, R | W, 16 << 20)],
            vec![(GNU_STACK, R | W, 256 << 20)],
            vec![(GNU_STACK, R | W, 1 << 20), (GNU_STACK, R | W, 2 << 20)],
            vec![(GNU_STACK, R | W, 2 << 20), (GNU_STACK, R | W, 0)],
            vec![(NOTE, R, 5 << 20), (GNU_STACK, R | W, 3 << 20)],
        ] {
            let file = valid_dyn(&extra);
            let want = main_stack_size(&parse(&file).unwrap());
            let headers = headers_len(&file[..64]).unwrap();
            assert_eq!(
                main_stack_size_in(&file[..headers]),
                Some(want),
                "{extra:?}"
            );
            assert_eq!(main_stack_size_in(&file), Some(want), "{extra:?}");
            // SAFETY: the file's own bytes, headers and all, readable for the call.
            assert_eq!(unsafe { own_main_stack_size(file.as_ptr()) }, Some(want));
            // Without the whole table: nothing.
            assert_eq!(main_stack_size_in(&file[..headers - 1]), None, "{extra:?}");
        }
        assert_eq!(
            main_stack_size_in(&valid()),
            Some(8 << 20),
            "a fixed-address file"
        );
        // More than a stack may be, no ELF header, nothing at all.
        let over = valid_dyn(&[(GNU_STACK, R | W, (256 << 20) + 1)]);
        assert!(parse(&over).is_err());
        assert_eq!(main_stack_size_in(&over), None);
        assert_eq!(main_stack_size_in(&[0; 64]), None);
        assert_eq!(main_stack_size_in(&[]), None);
        // SAFETY: null is allowed, and read from nowhere.
        assert_eq!(unsafe { own_main_stack_size(core::ptr::null()) }, None);
    }

    fn text(e: ElfError) -> std::string::String {
        std::format!("{e}")
    }

    /// The limits a refusal names are the ones in force (Task 2 review m4): the text is
    /// written from the constants, and reads as it did.
    #[test]
    fn limit_refusal_messages() {
        assert_eq!((MAX_SEGMENTS, HEADERS_MAX), (16, 64 << 10));
        assert_eq!(text(ElfError::TooManySegments), "has more than 16 segments");
        assert_eq!(
            text(ElfError::HeadersTooLarge),
            "has headers larger than 64 KiB"
        );
    }

    #[test]
    fn stack_refusal_message() {
        assert_eq!(
            text(ElfError::StackTooLarge { asked: 300 << 20 }),
            "asks for a 300 MiB stack; the most is 256 MiB"
        );
        assert_eq!(
            text(ElfError::StackTooLarge { asked: 1 << 30 }),
            "asks for a 1 GiB stack; the most is 256 MiB"
        );
        // Whole GiB only for a multiple of 1 GiB; else MiB, rounded up.
        assert_eq!(
            text(ElfError::StackTooLarge { asked: 3 << 30 }),
            "asks for a 3 GiB stack; the most is 256 MiB"
        );
        assert_eq!(
            text(ElfError::StackTooLarge {
                asked: (256 << 20) + 1
            }),
            "asks for a 257 MiB stack; the most is 256 MiB"
        );
        assert_eq!(
            text(ElfError::StackTooLarge {
                asked: (1 << 30) + 1
            }),
            "asks for a 1025 MiB stack; the most is 256 MiB"
        );
        // The largest number does not overflow.
        assert_eq!(
            text(ElfError::StackTooLarge { asked: u64::MAX }),
            "asks for a 17592186044416 MiB stack; the most is 256 MiB"
        );
        // The message a refused file gives is the parser's own error, shown.
        let e = parse(&valid_dyn(&[(GNU_STACK, R | W, 300 << 20)])).unwrap_err();
        assert_eq!(text(e), "asks for a 300 MiB stack; the most is 256 MiB");
    }

    #[test]
    fn interp_message() {
        assert_eq!(
            text(ElfError::NeedsInterpreter),
            "needs shared libraries (phase 7.7)"
        );
        let e = parse(&valid_dyn(&[(INTERP, R, 0x1c)])).unwrap_err();
        assert_eq!(text(e), "needs shared libraries (phase 7.7)");
    }

    #[test]
    fn every_error_has_a_message() {
        let all = [
            ElfError::TooShort,
            ElfError::TooManySegments,
            ElfError::BadMagic,
            ElfError::Not64Bit,
            ElfError::NotLittleEndian,
            ElfError::NotX86_64,
            ElfError::NotExecutable,
            ElfError::SegmentOutOfFile,
            ElfError::SegmentOverflow,
            ElfError::SegmentNotUser,
            ElfError::SegmentsOverlap,
            ElfError::EntryNotExecutable,
            ElfError::WritableAndExecutable,
            ElfError::HeadersTooLarge,
            ElfError::NeedsInterpreter,
            ElfError::StackTooLarge { asked: 1 << 40 },
        ];
        for (i, e) in all.iter().enumerate() {
            let t = text(*e);
            // One line that reads after `<name>: `.
            assert!(
                !t.is_empty() && !t.contains('\n') && !t.ends_with('.'),
                "{e:?}"
            );
            assert!(t.starts_with(|c: char| c.is_ascii_lowercase()), "{e:?}");
            for other in &all[i + 1..] {
                assert_ne!(t, text(*other));
            }
        }
    }

    /// A small seeded generator (xorshift64*), so a failure names its input.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// Invariant P1: 10 000 seeded mutations of files of both kinds, with every header type
    /// the parser reads. None panics; whatever parses keeps the parser's promises.
    #[test]
    fn random_mutations_never_panic() {
        let bases = [
            valid(),
            valid_dyn(&[]),
            valid_dyn(&[(GNU_STACK, R | W, 1 << 20)]),
            valid_dyn(&[(NOTE, R, 0x20), (GNU_STACK, R | W, 0)]),
            valid_dyn(&[(INTERP, R, 0x1c), (GNU_STACK, R | W | X, 300 << 20)]),
        ];
        let types = [0u32, 1, 2, 3, 4, 6, 7, GNU_STACK, 0x6474_e552, u32::MAX];
        let sizes = [
            0u64,
            1,
            4095,
            4096,
            64 << 10,
            8 << 20,
            256 << 20,
            (256 << 20) + 1,
            1 << 30,
            1 << 47,
            USER_TOP,
            u64::MAX,
        ];
        let mut rng = Rng(0x5eed_75b2_0000_0001);
        let (mut parsed, mut refused) = (0u32, 0u32);
        for case in 0..10_000u32 {
            let mut b = bases[rng.below(bases.len() as u64) as usize].clone();
            let headers = 64 + 56 * usize::from(u16::from_le_bytes([b[56], b[57]]));
            for _ in 0..=rng.below(4) {
                match rng.below(5) {
                    // A random byte anywhere in the headers.
                    0 => {
                        let at = rng.below(headers as u64) as usize;
                        b[at] = rng.next() as u8;
                    }
                    // A program header's type.
                    1 => {
                        let at = 64 + 56 * rng.below((headers as u64 - 64) / 56) as usize;
                        let t = types[rng.below(types.len() as u64) as usize];
                        b[at..at + 4].copy_from_slice(&t.to_le_bytes());
                    }
                    // One of a program header's 64-bit fields, an edge value.
                    2 => {
                        let at = 64 + 56 * rng.below((headers as u64 - 64) / 56) as usize;
                        let field = [8, 16, 32, 40][rng.below(4) as usize];
                        let v = sizes[rng.below(sizes.len() as u64) as usize];
                        b[at + field..at + field + 8].copy_from_slice(&v.to_le_bytes());
                    }
                    // The file's type.
                    3 => b[16] = rng.below(5) as u8,
                    // The entry point.
                    _ => {
                        let v = sizes[rng.below(sizes.len() as u64) as usize];
                        b[24..32].copy_from_slice(&v.to_le_bytes());
                    }
                }
            }
            // One file in eight is cut short.
            if rng.below(8) == 0 {
                b.truncate(rng.below(b.len() as u64 + 1) as usize);
            }
            let file_len = [b.len() as u64, 0, u64::MAX][rng.below(3) as usize];
            let _ = headers_len(&b[..b.len().min(64)]);
            let _ = parse_headers(&b, file_len);
            match parse(&b) {
                Ok(img) => {
                    parsed += 1;
                    assert!(img.segments.len() <= MAX_SEGMENTS, "case {case}");
                    let kind = if b[16] == 3 {
                        ElfKind::Dyn
                    } else {
                        ElfKind::Exec
                    };
                    assert_eq!(img.kind, kind, "case {case}");
                    if let Some(size) = img.stack_size {
                        assert!(size > 0 && size <= 256 << 20, "case {case}");
                    }
                    let stack = main_stack_size(&img);
                    assert!((64 << 10..=256 << 20).contains(&stack), "case {case}");
                    assert_eq!(stack % 4096, 0, "case {case}");
                    for s in &img.segments {
                        assert!(s.memsz > 0 && s.vaddr + s.memsz <= USER_TOP, "case {case}");
                        assert!(!(s.writable && s.executable), "case {case}");
                    }
                }
                Err(e) => {
                    refused += 1;
                    let _ = text(e);
                }
            }
        }
        // Both outcomes are well represented, or the test tests nothing.
        assert!(
            parsed > 500 && refused > 500,
            "{parsed} parsed, {refused} refused"
        );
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
