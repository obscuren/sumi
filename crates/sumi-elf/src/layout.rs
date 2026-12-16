//! The rules of a program file's layout (invariants M9, B16): what Sumi's loader, a program's
//! own start code and (for a dynamic C program) musl's run-time linker need of the file's
//! program headers. One code for the build (`xtask` checks every file it makes) and for Sumi
//! (`elfcheck` runs it on a file there).
//!
//! The linker scripts (`user/sumi-rt/user.ld` and its two siblings) name every section and
//! put them in one order, so that no two segments share a page and everything the relocator
//! writes lies in a writable segment. A section the script does not name is placed by the
//! linker's own rule, wherever that is; a compiler update that adds one could land it in the
//! wrong segment unseen. So the build looks at what the linker made, not at the script.
//!
//! Four kinds of file ([`Kind`]); [`check`] says what is wrong with a file, in words that
//! follow the file's name, or nothing. Readers of more of a file (`xtask`'s of the dynamic
//! section) use [`headers`] and [`interpreter`].

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use sumi_abi::INTERP_PATH;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Phdr {
    pub kind: u32,
    pub flags: u32,
    pub offset: u64,
    pub vaddr: u64,
    pub filesz: u64,
    pub memsz: u64,
}

/// What [`headers`] reads of a file.
pub struct Elf {
    /// `e_type`.
    pub kind: u16,
    pub phdrs: Vec<Phdr>,
    /// Where the program-header table ends in the file.
    pub table_end: u64,
}

pub const ET_EXEC: u16 = 2;
pub const ET_DYN: u16 = 3;
pub const PT_LOAD: u32 = 1;
pub const PT_DYNAMIC: u32 = 2;
pub const PT_INTERP: u32 = 3;
pub const PT_PHDR: u32 = 6;
pub const PT_GNU_STACK: u32 = 0x6474_e551;
pub const PT_GNU_RELRO: u32 = 0x6474_e552;
pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PAGE: u64 = 4096;

/// `N` bytes at `at`, wherever a hostile header points.
pub fn bytes<const N: usize>(elf: &[u8], at: usize) -> Option<[u8; N]> {
    elf.get(at..)?.get(..N)?.try_into().ok()
}

/// The file's type (`e_type`) and its program headers; an error if `elf` is no 64-bit
/// little-endian x86_64 ELF file or its header table lies outside it.
pub fn headers(elf: &[u8]) -> Result<Elf, String> {
    headers_for(elf, crate::Machine::TARGET)
}

pub fn headers_for(elf: &[u8], machine: crate::Machine) -> Result<Elf, String> {
    let u16_at = |at: usize| bytes(elf, at).map(u16::from_le_bytes);
    let u32_at = |at: usize| bytes(elf, at).map(u32::from_le_bytes);
    let u64_at = |at: usize| bytes(elf, at).map(u64::from_le_bytes);
    let short = || "is cut short".to_string();
    if elf.get(..4) != Some(b"\x7fELF") || elf.get(4..6) != Some(&[2, 1]) {
        return Err("is no 64-bit little-endian ELF file".into());
    }
    if u16_at(18) != Some(machine as u16) {
        return Err(match machine {
            crate::Machine::X86_64 => "is not built for x86_64",
            crate::Machine::Aarch64 => "is not built for aarch64",
        }
        .into());
    }
    let e_type = u16_at(16).ok_or_else(short)?;
    let phoff = usize::try_from(u64_at(32).ok_or_else(short)?).map_err(|_| short())?;
    let phentsize = usize::from(u16_at(54).ok_or_else(short)?);
    let phnum = usize::from(u16_at(56).ok_or_else(short)?);
    if phentsize < 56 {
        return Err(format!("has program headers of {phentsize} bytes"));
    }
    // No more room than the file could hold headers for: the count is the file's word, and a
    // short file that claims 65 535 headers must not cost their room (`elfcheck` reads users'
    // files on Sumi; Task 8's review, m2). `phentsize` is at least 56 here.
    let mut phdrs = Vec::with_capacity(phnum.min(elf.len() / phentsize));
    for i in 0..phnum {
        // Past the file's end for any offset that would overflow: cut short.
        let at = phoff.saturating_add(i * phentsize).min(usize::MAX - 64);
        phdrs.push(Phdr {
            kind: u32_at(at).ok_or_else(short)?,
            flags: u32_at(at + 4).ok_or_else(short)?,
            offset: u64_at(at + 8).ok_or_else(short)?,
            vaddr: u64_at(at + 16).ok_or_else(short)?,
            filesz: u64_at(at + 32).ok_or_else(short)?,
            memsz: u64_at(at + 40).ok_or_else(short)?,
        });
    }
    Ok(Elf {
        kind: e_type,
        phdrs,
        table_end: (phoff as u64).saturating_add((phnum * phentsize) as u64),
    })
}

/// Which kind of file a layout check is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A static-pie, laid out by one of the linker scripts: every Rust program and the static
    /// C programs.
    Static,
    /// A dynamic C program: it names the one run-time linker Sumi has, and is laid out by the
    /// linker's own rules.
    Dynamic,
    /// The run-time linker, `libc.so`, or a shared library: position-independent from address
    /// 0, naming no run-time linker.
    Linker,
    /// A fixed-address program, what `tcc -static` writes (`ET_EXEC`): it names no linker and
    /// has no dynamic section, since nothing relocates it.
    Fixed,
}

/// if it names one; an error if the header points outside the file or at no string.
pub fn interpreter(elf: &[u8], phdrs: &[Phdr]) -> Result<Option<String>, String> {
    let Some(p) = phdrs.iter().find(|p| p.kind == PT_INTERP) else {
        return Ok(None);
    };
    let bad = || "has a PT_INTERP header that names no string inside the file".to_string();
    let start = usize::try_from(p.offset).map_err(|_| bad())?;
    let len = usize::try_from(p.filesz).map_err(|_| bad())?;
    let name = elf
        .get(start..)
        .and_then(|rest| rest.get(..len))
        .ok_or_else(bad)?;
    match name.split_last() {
        Some((0, path)) if !path.contains(&0) => {
            Ok(Some(String::from_utf8_lossy(path).into_owned()))
        }
        _ => Err(bad()),
    }
}

/// Checks that `elf` is laid out as `kind` needs; the error says what is wrong (the caller
/// names the file). A [`Kind::Dynamic`] file must name `interp` as its run-time linker (always
/// [`INTERP_PATH`] but for the one test program that names another). What each kind must be:
///
/// - **All kinds:** no two `PT_LOAD` segments share a page (the loader's own rule,
///   `SegmentsOverlap`), none is writable and executable, any `PT_GNU_RELRO` run lies inside
///   one writable `PT_LOAD`, starting that segment and ending on a page boundary, and there
///   is a `PT_GNU_STACK` header (where a file's own main-stack size goes).
/// - **Static:** `ET_DYN` with no interpreter (`PT_INTERP`): a static-pie. It has a dynamic
///   section (`PT_DYNAMIC`) inside a writable `PT_LOAD`, and a RELRO run that starts on a
///   page boundary as well: the program's start code takes write away from the run's whole
///   pages once it has relocated itself (`sumi_elf::reloc::relro_pages`, invariant M6), so
///   the run must be whole pages and nothing else's. The linker pads no run under a
///   `SECTIONS` script, so the three scripts do.
/// - **Dynamic:** as Static, but it names exactly the one run-time linker Sumi has; its first
///   `PT_LOAD` begins at the file's first byte and holds the ELF header and the whole
///   program-header table, and it has a `PT_PHDR` header (musl finds where the program is
///   loaded only by comparing the address of the headers in memory with `PT_PHDR`'s); and its
///   RELRO run may start inside a page (the linker's own layout; musl's linker rounds the
///   start down).
/// - **Linker:** as Dynamic, but it names no run-time linker itself, needs no `PT_PHDR`, and
///   its first `PT_LOAD` is at address 0 (its start code takes the address of the ELF header
///   for its base).
/// - **Fixed:** `ET_EXEC` that [`crate::parse`] accepts as a fixed-address file, every
///   segment between `sumi_abi::layout::EXEC_START` and `EXEC_END` (what the kernel's loader
///   takes); no interpreter and no `PT_DYNAMIC`; its first `PT_LOAD` begins at the file's first byte and
///   holds the program headers (the static start reads them at `__ehdr_start`); it has a
///   RELRO run, which may start inside a page as a dynamic file's does.
pub fn check(elf: &[u8], kind: Kind, interp: &str) -> Result<(), String> {
    check_for(elf, kind, interp, crate::Machine::TARGET)
}

/// Check a foreign guest image without relaxing the machine check.
pub fn check_for(
    elf: &[u8],
    kind: Kind,
    interp: &str,
    machine: crate::Machine,
) -> Result<(), String> {
    let Elf {
        kind: e_type,
        phdrs,
        table_end,
    } = headers_for(elf, machine)?;
    if kind == Kind::Fixed {
        if e_type != ET_EXEC {
            return Err(format!(
                "is not a fixed-address file (e_type {e_type}, not ET_EXEC)"
            ));
        }
        // What the loader says of the file, word for word.
        match crate::parse_headers_for(elf, elf.len() as u64, machine) {
            Ok(image) if image.kind == crate::ElfKind::Exec => {}
            Ok(_) => return Err("is not a fixed-address file".into()),
            Err(e) => return Err(e.to_string()),
        }
    } else if e_type != ET_DYN {
        return Err(format!(
            "is not position-independent (e_type {e_type}, not ET_DYN)"
        ));
    }
    match (kind, interpreter(elf, &phdrs)?) {
        (Kind::Static, Some(_)) => {
            return Err("names an interpreter (PT_INTERP): it is not a static-pie".into());
        }
        (Kind::Linker, Some(_)) => {
            return Err("names an interpreter (PT_INTERP): a run-time linker has none".into());
        }
        (Kind::Fixed, Some(_)) => {
            return Err("names an interpreter (PT_INTERP): a fixed-address file has none".into());
        }
        (Kind::Dynamic, None) => {
            return Err("names no interpreter (PT_INTERP): it is not a dynamic program".into());
        }
        (Kind::Dynamic, Some(path)) if path != interp => {
            return Err(format!(
                "names the interpreter {path:?} (PT_INTERP): Sumi has only {INTERP_PATH}"
            ));
        }
        _ => {}
    }
    if kind != Kind::Static {
        // The headers in memory: the first segment begins at the file's first byte and
        // holds them all.
        let first = phdrs.iter().find(|p| p.kind == PT_LOAD);
        if !first.is_some_and(|p| p.offset == 0 && table_end <= p.filesz) {
            return Err(
                "has no first segment that begins at the file's first byte and holds its program headers: the run-time linker could not read them in memory"
                    .into(),
            );
        }
        if kind == Kind::Dynamic && !phdrs.iter().any(|p| p.kind == PT_PHDR) {
            return Err(
                "has no PT_PHDR header: musl's linker could not tell where the program is loaded"
                    .into(),
            );
        }
        if kind == Kind::Linker && first.is_some_and(|p| p.vaddr != 0) {
            return Err(
                "has its first segment at an address other than 0: its start code takes the ELF header's address for its base"
                    .into(),
            );
        }
    }
    let end = |p: &Phdr| {
        p.vaddr
            .checked_add(p.memsz)
            .ok_or_else(|| format!("has a header at {:#x} that overflows", p.vaddr))
    };
    let loads: Vec<&Phdr> = phdrs
        .iter()
        .filter(|p| p.kind == PT_LOAD && p.memsz > 0)
        .collect();
    if kind == Kind::Fixed {
        // The kernel's loader places a fixed-address file where it says, but only there:
        // nothing in the first page (a null pointer faults) and nothing in the random zones.
        use sumi_abi::layout::{EXEC_END, EXEC_START};
        for p in &loads {
            if p.vaddr < EXEC_START || end(p)? > EXEC_END {
                return Err(format!(
                    "has a segment at {:#x} with {:#x} bytes, outside the addresses a \
                     fixed-address file may have ({EXEC_START:#x} to {EXEC_END:#x}): the \
                     loader refuses it",
                    p.vaddr, p.memsz
                ));
            }
        }
    }
    for (i, a) in loads.iter().enumerate() {
        if a.flags & PF_W != 0 && a.flags & PF_X != 0 {
            return Err(format!(
                "has a writable and executable segment at {:#x}",
                a.vaddr
            ));
        }
        let pages = |p: &Phdr| Ok::<_, String>((p.vaddr / PAGE, (end(p)? - 1) / PAGE));
        let (a0, a1) = pages(a)?;
        for b in &loads[i + 1..] {
            let (b0, b1) = pages(b)?;
            if a0 <= b1 && b0 <= a1 {
                return Err(format!(
                    "has two segments that share a page (at {:#x} and {:#x}): a section landed \
                     outside the linker script's order",
                    a.vaddr, b.vaddr
                ));
            }
        }
    }
    // The writable segment that holds all of `p`, if one does.
    let writable_load = |p: &Phdr| -> Result<Option<&Phdr>, String> {
        let p_end = end(p)?;
        for l in &loads {
            if l.flags & PF_W != 0 && l.vaddr <= p.vaddr && p_end <= end(l)? {
                return Ok(Some(l));
            }
        }
        Ok(None)
    };
    let (mut dynamic, mut relro) = (false, false);
    for p in &phdrs {
        let name = match p.kind {
            PT_DYNAMIC if kind == Kind::Fixed => {
                return Err(
                    "has a dynamic section (PT_DYNAMIC): nothing relocates a fixed-address file"
                        .into(),
                );
            }
            PT_DYNAMIC => {
                dynamic = true;
                "its dynamic section (PT_DYNAMIC)"
            }
            PT_GNU_RELRO => {
                relro = true;
                "its RELRO run (PT_GNU_RELRO)"
            }
            _ => continue,
        };
        let Some(load) = writable_load(p)? else {
            return Err(format!(
                "has {name}, at {:#x}, outside every writable segment: the relocator could not \
                 write there",
                p.vaddr
            ));
        };
        if p.kind != PT_GNU_RELRO {
            continue;
        }
        let what = if load.vaddr != p.vaddr {
            "does not start its writable segment"
        } else if kind == Kind::Static && p.vaddr % PAGE != 0 {
            "does not start on a page boundary"
        } else if end(p)? % PAGE != 0 || p.memsz == 0 {
            "does not end on a page boundary"
        } else {
            continue;
        };
        return Err(format!(
            "has {name}, at {:#x} with {:#x} bytes, that {what}: the start code could not \
             make all of it, and nothing else, read-only",
            p.vaddr, p.memsz
        ));
    }
    if !dynamic && kind != Kind::Fixed {
        return Err("has no dynamic section (PT_DYNAMIC)".into());
    }
    if !relro {
        return Err(
            "has no RELRO run (PT_GNU_RELRO): nothing of it would be read-only after start".into(),
        );
    }
    if !phdrs.iter().any(|p| p.kind == PT_GNU_STACK) {
        return Err("has no PT_GNU_STACK header".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const R: u32 = 4;
    const W: u32 = 2;
    const X: u32 = 1;

    fn check_layout(elf: &[u8]) -> Result<(), String> {
        check(elf, Kind::Static, INTERP_PATH)
    }

    fn check_layout_dynamic(elf: &[u8]) -> Result<(), String> {
        check(elf, Kind::Dynamic, INTERP_PATH)
    }

    fn check_layout_linker(elf: &[u8]) -> Result<(), String> {
        check(elf, Kind::Linker, INTERP_PATH)
    }

    fn build(e_type: u16, phdrs: &[(u32, u32, u64, u64)]) -> Vec<u8> {
        let mut b = vec![0u8; 64 + 56 * phdrs.len()];
        b[0..4].copy_from_slice(b"\x7fELF");
        (b[4], b[5], b[6]) = (2, 1, 1);
        b[16..18].copy_from_slice(&e_type.to_le_bytes());
        b[18..20].copy_from_slice(&62u16.to_le_bytes());
        b[32..40].copy_from_slice(&64u64.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        b[56..58].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        for (i, &(kind, flags, vaddr, memsz)) in phdrs.iter().enumerate() {
            let at = 64 + 56 * i;
            b[at..at + 4].copy_from_slice(&kind.to_le_bytes());
            b[at + 4..at + 8].copy_from_slice(&flags.to_le_bytes());
            b[at + 16..at + 24].copy_from_slice(&vaddr.to_le_bytes());
            b[at + 40..at + 48].copy_from_slice(&memsz.to_le_bytes());
        }
        b
    }

    /// The layout the linker scripts give: headers and read-only data, text, then the
    /// writable segment holding the RELRO run (with the dynamic section) and the data.
    fn good() -> Vec<(u32, u32, u64, u64)> {
        vec![
            (6, R, 0x40, 0x1c0),
            (PT_LOAD, R, 0, 0x800),
            (PT_LOAD, R | X, 0x1000, 0x2345),
            (PT_LOAD, R | W, 0x4000, 0x1800),
            (PT_DYNAMIC, R | W, 0x4010, 0xb0),
            (PT_GNU_RELRO, R, 0x4000, 0x1000),
            (PT_GNU_STACK, R | W, 0, 0),
        ]
    }

    fn chk(phdrs: &[(u32, u32, u64, u64)]) -> Result<(), String> {
        check_layout(&build(3, phdrs))
    }

    #[test]
    fn the_scripts_layout_passes() {
        assert_eq!(chk(&good()), Ok(()));
        // With a stack size of its own.
        let mut phdrs = good();
        phdrs[6].3 = 16 << 10;
        assert_eq!(chk(&phdrs), Ok(()));
    }

    #[test]
    fn a_fixed_address_file_is_refused() {
        let err = check_layout(&build(2, &good())).unwrap_err();
        assert!(err.contains("not position-independent"), "{err}");
    }

    #[test]
    fn an_interpreter_is_refused() {
        let mut phdrs = good();
        phdrs.push((PT_INTERP, R, 0x200, 0x1c));
        assert!(chk(&phdrs).unwrap_err().contains("PT_INTERP"));
    }

    #[test]
    fn segments_sharing_a_page_are_refused() {
        // Text first, as the old script had it: the headers' segment and the text share
        // page 0.
        let mut phdrs = good();
        phdrs[2] = (PT_LOAD, R | X, 0x800, 0x700);
        assert!(chk(&phdrs).unwrap_err().contains("share a page"));
        // Touching pages do not share one.
        let mut phdrs = good();
        phdrs[1] = (PT_LOAD, R, 0, 0x1000);
        assert_eq!(chk(&phdrs), Ok(()));
        phdrs[1] = (PT_LOAD, R, 0, 0x1001);
        assert!(chk(&phdrs).unwrap_err().contains("share a page"));
    }

    #[test]
    fn writable_and_executable_is_refused() {
        let mut phdrs = good();
        phdrs[2].1 = R | W | X;
        assert!(chk(&phdrs).unwrap_err().contains("writable and executable"));
    }

    #[test]
    fn relocated_sections_must_be_writable() {
        // The dynamic section in the read-only segment.
        let mut phdrs = good();
        phdrs[4] = (PT_DYNAMIC, R | W, 0x100, 0xb0);
        assert!(chk(&phdrs).unwrap_err().contains("PT_DYNAMIC"));
        // Reaching past the writable segment's end.
        let mut phdrs = good();
        phdrs[4] = (PT_DYNAMIC, R | W, 0x5700, 0x200);
        assert!(chk(&phdrs).unwrap_err().contains("PT_DYNAMIC"));
        // The RELRO run in the text.
        let mut phdrs = good();
        phdrs[5] = (PT_GNU_RELRO, R, 0x1000, 0x1000);
        assert!(chk(&phdrs).unwrap_err().contains("PT_GNU_RELRO"));
        // No dynamic section at all: nothing to relocate by.
        let mut phdrs = good();
        phdrs.remove(4);
        assert!(chk(&phdrs).unwrap_err().contains("no dynamic section"));
    }

    /// Phase 7.7 Task 2 (pre-flight A9; invariant M6): every runtime's start takes write away
    /// from the whole pages of the file's RELRO run, so the run of a file a linker script
    /// laid out must be whole pages and nothing else's: it starts its writable segment, on a
    /// page boundary, and ends on one. A file without a run has nothing protected.
    #[test]
    fn check_layout_wants_page_aligned_relro() {
        assert_eq!(chk(&good()), Ok(()));
        // A run of several pages, in a segment of its own (what the scripts give).
        let mut phdrs = good();
        phdrs[3] = (PT_LOAD, R | W, 0x4000, 0x2000);
        phdrs[5] = (PT_GNU_RELRO, R, 0x4000, 0x2000);
        phdrs.insert(4, (PT_LOAD, R | W, 0x6000, 0x90));
        assert_eq!(chk(&phdrs), Ok(()));
        // Ending inside a page (what the scripts gave before: the linker pads no run under
        // a script): the start would leave the run's last page writable.
        for memsz in [0x128, 0x800, 0xfff, 0x1001, 0x1288] {
            let mut phdrs = good();
            phdrs[5].3 = memsz;
            let err = chk(&phdrs).unwrap_err();
            assert!(
                err.contains("PT_GNU_RELRO") && err.contains("does not end on a page boundary"),
                "{memsz:#x}: {err}"
            );
        }
        // Not at its segment's start: writable data would lie before it on its first page.
        let mut phdrs = good();
        phdrs[5] = (PT_GNU_RELRO, R, 0x4800, 0x800);
        let err = chk(&phdrs).unwrap_err();
        assert!(err.contains("does not start its writable segment"), "{err}");
        let mut phdrs = good();
        phdrs[3] = (PT_LOAD, R | W, 0x4000, 0x2800);
        phdrs[5] = (PT_GNU_RELRO, R, 0x5000, 0x1000);
        let err = chk(&phdrs).unwrap_err();
        assert!(err.contains("does not start its writable segment"), "{err}");
        // At its segment's start, but the segment starts inside a page (the linker's layout
        // without a script): a static file is laid out by a script, and is refused.
        let mut phdrs = good();
        phdrs[3] = (PT_LOAD, R | W, 0x4010, 0x17f0);
        phdrs[4] = (PT_DYNAMIC, R | W, 0x4020, 0xb0);
        phdrs[5] = (PT_GNU_RELRO, R, 0x4010, 0xff0);
        let err = chk(&phdrs).unwrap_err();
        assert!(err.contains("does not start on a page boundary"), "{err}");
        // No run at all.
        let mut phdrs = good();
        phdrs.remove(5);
        let err = chk(&phdrs).unwrap_err();
        assert!(err.contains("has no RELRO run (PT_GNU_RELRO)"), "{err}");
    }

    #[test]
    fn a_stack_header_is_required() {
        let mut phdrs = good();
        phdrs.pop();
        assert!(chk(&phdrs).unwrap_err().contains("PT_GNU_STACK"));
    }

    /// A file with the headers `phdrs` as [`build`] makes them, but each lying in the file
    /// where it lies in memory (offset = address, size in the file = size in memory), and
    /// with `interp`, if given, as the string a `PT_INTERP` header names, after everything
    /// else (its NUL included in the header's size).
    fn build_file(e_type: u16, phdrs: &[(u32, u32, u64, u64)], interp: Option<&[u8]>) -> Vec<u8> {
        let mut phdrs = phdrs.to_vec();
        let top = phdrs
            .iter()
            .map(|p| p.2 + p.3)
            .max()
            .unwrap_or(0)
            .max(0x400);
        if let Some(name) = interp {
            phdrs.insert(1, (PT_INTERP, R, top, name.len() as u64));
        }
        let mut b = build(e_type, &phdrs);
        for (i, &(_, _, vaddr, memsz)) in phdrs.iter().enumerate() {
            let at = 64 + 56 * i;
            b[at + 8..at + 16].copy_from_slice(&vaddr.to_le_bytes());
            b[at + 32..at + 40].copy_from_slice(&memsz.to_le_bytes());
        }
        if let Some(name) = interp {
            b.resize(top as usize, 0);
            b.extend_from_slice(name);
        }
        b
    }

    /// The layout the linker gives a dynamic program by its own rules (no script): as
    /// [`good`], but the RELRO run starts inside a page (where the text's last page ends in
    /// the file) and is padded to a page's end.
    fn dynamic_good() -> Vec<(u32, u32, u64, u64)> {
        vec![
            (PT_PHDR, R, 0x40, 0x230),
            (PT_LOAD, R, 0, 0x800),
            (PT_LOAD, R | X, 0x1800, 0x345),
            (PT_LOAD, R | W, 0x2b48, 0x4b8),
            (PT_LOAD, R | W, 0x4000, 0x90),
            (PT_DYNAMIC, R | W, 0x2b58, 0x1a0),
            (PT_GNU_RELRO, R, 0x2b48, 0x4b8),
            (PT_GNU_STACK, R | W, 0, 0),
        ]
    }

    fn path() -> Vec<u8> {
        format!("{INTERP_PATH}\0").into_bytes()
    }

    /// Phase 7.7 Task 6: a dynamic C program names the one run-time linker Sumi has, holds
    /// its own headers in its first segment (with a `PT_PHDR`), and is laid out by the
    /// linker's own rules.
    #[test]
    fn check_layout_dynamic_wants_the_one_interpreter() {
        assert_eq!(INTERP_PATH, "/sys/lib/ld-musl-x86_64.so.1");
        let good = build_file(3, &dynamic_good(), Some(&path()));
        assert_eq!(check_layout_dynamic(&good), Ok(()));
        // The same file is no static-pie, and no run-time linker.
        let err = check_layout(&good).unwrap_err();
        assert!(
            err.contains("PT_INTERP") && err.contains("not a static-pie"),
            "{err}"
        );
        let err = check_layout_linker(&good).unwrap_err();
        assert!(err.contains("a run-time linker has none"), "{err}");
        // No interpreter; another one (Linux's own path); a name that is cut off.
        let err = check_layout_dynamic(&build_file(3, &dynamic_good(), None)).unwrap_err();
        assert!(err.contains("names no interpreter"), "{err}");
        for other in [
            "/lib/ld-musl-x86_64.so.1\0",
            "/sys/lib/ld-musl-x86_64.so.1x\0",
            "\0",
        ] {
            let file = build_file(3, &dynamic_good(), Some(other.as_bytes()));
            let err = check_layout_dynamic(&file).unwrap_err();
            assert!(err.contains("names the interpreter"), "{other:?}: {err}");
        }
        for broken in [&b"/sys/lib/ld-musl-x86_64.so.1"[..], b"/sys\0/lib\0", b""] {
            let file = build_file(3, &dynamic_good(), Some(broken));
            let err = check_layout_dynamic(&file).unwrap_err();
            assert!(
                err.contains("names no string inside the file"),
                "{broken:?}: {err}"
            );
        }
        let mut outside = good.clone();
        outside[64 + 56 + 8..64 + 56 + 16].copy_from_slice(&(1u64 << 40).to_le_bytes());
        assert!(check_layout_dynamic(&outside).is_err());
        // The first segment does not begin the file, or ends before the header table does
        // (the table of 9 headers ends at 0x238).
        let first = 64 + 56 * 2;
        let mut moved = good.clone();
        moved[first + 8..first + 16].copy_from_slice(&0x1000u64.to_le_bytes());
        let err = check_layout_dynamic(&moved).unwrap_err();
        assert!(err.contains("begins at the file's first byte"), "{err}");
        let mut short = good.clone();
        short[first + 32..first + 40].copy_from_slice(&0x237u64.to_le_bytes());
        assert!(check_layout_dynamic(&short).is_err());
        short[first + 32..first + 40].copy_from_slice(&0x238u64.to_le_bytes());
        assert_eq!(check_layout_dynamic(&short), Ok(()));
        // No `PT_PHDR`: musl could not find the program.
        let mut phdrs = dynamic_good();
        phdrs[0].0 = 4;
        let err = check_layout_dynamic(&build_file(3, &phdrs, Some(&path()))).unwrap_err();
        assert!(err.contains("PT_PHDR"), "{err}");
        // The RELRO run may start inside a page, but must start its segment and end on a
        // page boundary; a static file's must start on one too.
        let err = check_layout(&build_file(3, &dynamic_good(), None)).unwrap_err();
        assert!(err.contains("does not start on a page boundary"), "{err}");
        let mut phdrs = dynamic_good();
        phdrs[6].3 = 0x4b0;
        let err = check_layout_dynamic(&build_file(3, &phdrs, Some(&path()))).unwrap_err();
        assert!(err.contains("does not end on a page boundary"), "{err}");
        let mut phdrs = dynamic_good();
        phdrs[6] = (PT_GNU_RELRO, R, 0x2c00, 0x400);
        let err = check_layout_dynamic(&build_file(3, &phdrs, Some(&path()))).unwrap_err();
        assert!(err.contains("does not start its writable segment"), "{err}");
        // What holds for every file holds here: the type, the pages, the stack header.
        let err = check_layout_dynamic(&build_file(2, &dynamic_good(), Some(&path()))).unwrap_err();
        assert!(err.contains("not position-independent"), "{err}");
        let mut phdrs = dynamic_good();
        phdrs[3] = (PT_LOAD, R | W, 0x1b48, 0x4b8);
        phdrs[5].2 = 0x1b58;
        phdrs[6].2 = 0x1b48;
        let err = check_layout_dynamic(&build_file(3, &phdrs, Some(&path()))).unwrap_err();
        assert!(err.contains("share a page"), "{err}");
        let mut phdrs = dynamic_good();
        phdrs.pop();
        let err = check_layout_dynamic(&build_file(3, &phdrs, Some(&path()))).unwrap_err();
        assert!(err.contains("PT_GNU_STACK"), "{err}");
    }

    /// Phase 7.7 Task 6: `libc.so`, the run-time linker, is a plain position-independent
    /// file at address 0 that holds its own headers and names no linker.
    #[test]
    fn check_layout_linker_wants_a_plain_file_at_zero() {
        // `libc.so` has a `PT_PHDR` too, and needs none.
        assert_eq!(
            check_layout_linker(&build_file(3, &dynamic_good(), None)),
            Ok(())
        );
        let mut phdrs = dynamic_good();
        phdrs.remove(0);
        assert_eq!(check_layout_linker(&build_file(3, &phdrs, None)), Ok(()));
        // A fixed-address file; one whose first segment is not at 0.
        let err = check_layout_linker(&build_file(2, &phdrs, None)).unwrap_err();
        assert!(err.contains("not position-independent"), "{err}");
        let mut file = build_file(3, &phdrs, None);
        file[64 + 16..64 + 24].copy_from_slice(&0x10000u64.to_le_bytes());
        let err = check_layout_linker(&file).unwrap_err();
        assert!(err.contains("an address other than 0"), "{err}");
        // A file laid out by a script (the static programs') passes too: it is stricter.
        assert_eq!(check_layout_linker(&build_file(3, &good(), None)), Ok(()));
    }

    #[test]
    fn broken_files_are_errors_not_panics() {
        let whole = build(3, &good());
        // Cut anywhere before the last field the check reads (the last header's size in
        // memory; only its alignment, 8 bytes, comes after).
        for n in 0..whole.len() - 8 {
            assert!(check_layout(&whole[..n]).is_err(), "{n} bytes");
        }
        assert_eq!(check_layout(&whole[..whole.len() - 8]), Ok(()));
        // A header table far outside the file.
        for phoff in [1u64 << 40, u64::MAX - 8, u64::MAX] {
            let mut b = whole.clone();
            b[32..40].copy_from_slice(&phoff.to_le_bytes());
            assert!(check_layout(&b).is_err(), "{phoff:#x}");
        }
        let mut phdrs = good();
        phdrs[3] = (PT_LOAD, R | W, u64::MAX - 10, 0x1000);
        assert!(chk(&phdrs).is_err());
    }

    /// What `tcc -static` writes: the headers and read-only data from the file's first byte,
    /// text, then the writable segment holding the RELRO run and the data, at fixed addresses.
    fn fixed_good() -> Vec<(u32, u32, u64, u64)> {
        vec![
            (PT_LOAD, R, 0x40_0000, 0x800),
            (PT_LOAD, R | X, 0x40_1000, 0x345),
            (PT_LOAD, R | W, 0x40_3000, 0x1800),
            (PT_GNU_RELRO, R, 0x40_3000, 0x1000),
            (PT_GNU_STACK, R | W, 0, 0),
        ]
    }

    /// A file of `e_type` with the headers `phdrs`: the first `PT_LOAD` is the file's first
    /// `0x800` bytes (offset 0), the entry point is in the segment at `0x40_1000`, and a
    /// `PT_INTERP` header, if `interp` is given, names it after the headers.
    fn fixed_file(e_type: u16, phdrs: &[(u32, u32, u64, u64)], interp: Option<&[u8]>) -> Vec<u8> {
        let mut phdrs = phdrs.to_vec();
        if let Some(name) = interp {
            phdrs.insert(0, (PT_INTERP, R, 0, name.len() as u64));
        }
        let mut b = build(e_type, &phdrs);
        b[24..32].copy_from_slice(&0x40_1000u64.to_le_bytes());
        let mut first = true;
        for (i, &(kind, _, _, memsz)) in phdrs.iter().enumerate() {
            let at = 64 + 56 * i;
            if kind == PT_LOAD && first {
                first = false;
                b[at + 32..at + 40].copy_from_slice(&memsz.to_le_bytes());
            }
            if kind == PT_INTERP {
                b[at + 8..at + 16].copy_from_slice(&0x400u64.to_le_bytes());
                b[at + 32..at + 40].copy_from_slice(&memsz.to_le_bytes());
            }
        }
        b.resize(0x800, 0);
        if let Some(name) = interp {
            b[0x400..0x400 + name.len()].copy_from_slice(name);
        }
        b
    }

    fn check_fixed(phdrs: &[(u32, u32, u64, u64)]) -> Result<(), String> {
        check(&fixed_file(2, phdrs, None), Kind::Fixed, INTERP_PATH)
    }

    #[test]
    fn fixed_good_passes() {
        assert_eq!(check_fixed(&fixed_good()), Ok(()));
        // A RELRO run may start inside a page, as a dynamic file's does (no two segments
        // share a page, so the page's start is the segment's own).
        let mut phdrs = fixed_good();
        phdrs[2] = (PT_LOAD, R | W, 0x40_3010, 0x17f0);
        phdrs[3] = (PT_GNU_RELRO, R, 0x40_3010, 0xff0);
        assert_eq!(check_fixed(&phdrs), Ok(()));
        // With a stack size of its own.
        let mut phdrs = fixed_good();
        phdrs[4].3 = 16 << 10;
        assert_eq!(check_fixed(&phdrs), Ok(()));
        // The other kinds do not take it.
        let file = fixed_file(2, &fixed_good(), None);
        for kind in [Kind::Static, Kind::Dynamic, Kind::Linker] {
            let err = check(&file, kind, INTERP_PATH).unwrap_err();
            assert!(err.contains("not position-independent"), "{kind:?}: {err}");
        }
    }

    #[test]
    fn fixed_refuses_a_pie() {
        let err = check(
            &fixed_file(3, &fixed_good(), None),
            Kind::Fixed,
            INTERP_PATH,
        )
        .unwrap_err();
        assert_eq!(err, "is not a fixed-address file (e_type 3, not ET_EXEC)");
        // What `parse` refuses, it refuses: here the entry point is in no executable segment.
        let mut file = fixed_file(2, &fixed_good(), None);
        file[24..32].copy_from_slice(&0x40_0000u64.to_le_bytes());
        let err = check(&file, Kind::Fixed, INTERP_PATH).unwrap_err();
        assert_eq!(err, crate::ElfError::EntryNotExecutable.to_string());
    }

    #[test]
    fn fixed_refuses_an_interpreter() {
        let file = fixed_file(2, &fixed_good(), Some(b"/sys/lib/ld-musl-x86_64.so.1\0"));
        let err = check(&file, Kind::Fixed, INTERP_PATH).unwrap_err();
        assert!(err.contains("PT_INTERP"), "{err}");
    }

    #[test]
    fn fixed_refuses_a_dynamic_section() {
        let mut phdrs = fixed_good();
        phdrs.insert(3, (PT_DYNAMIC, R | W, 0x40_3010, 0xb0));
        let err = check_fixed(&phdrs).unwrap_err();
        assert_eq!(
            err,
            "has a dynamic section (PT_DYNAMIC): nothing relocates a fixed-address file"
        );
    }

    #[test]
    fn fixed_wants_its_headers_loaded() {
        // The first segment does not begin the file, or ends before the table does (the
        // table of 5 headers ends at 0x158).
        let file = fixed_file(2, &fixed_good(), None);
        let mut moved = file.clone();
        moved[64 + 8..64 + 16].copy_from_slice(&0x100u64.to_le_bytes());
        moved[64 + 32..64 + 40].copy_from_slice(&0x400u64.to_le_bytes());
        let err = check(&moved, Kind::Fixed, INTERP_PATH).unwrap_err();
        assert!(err.contains("begins at the file's first byte"), "{err}");
        let mut short = file.clone();
        short[64 + 32..64 + 40].copy_from_slice(&0x157u64.to_le_bytes());
        assert!(check(&short, Kind::Fixed, INTERP_PATH).is_err());
        short[64 + 32..64 + 40].copy_from_slice(&0x158u64.to_le_bytes());
        assert_eq!(check(&short, Kind::Fixed, INTERP_PATH), Ok(()));
    }

    #[test]
    fn fixed_wants_a_page_ended_relro() {
        for memsz in [0x128, 0x800, 0xfff, 0x1001] {
            let mut phdrs = fixed_good();
            phdrs[3].3 = memsz;
            let err = check_fixed(&phdrs).unwrap_err();
            assert!(
                err.contains("PT_GNU_RELRO") && err.contains("does not end on a page boundary"),
                "{memsz:#x}: {err}"
            );
        }
        // Not at its segment's start.
        let mut phdrs = fixed_good();
        phdrs[3] = (PT_GNU_RELRO, R, 0x40_3800, 0x800);
        let err = check_fixed(&phdrs).unwrap_err();
        assert!(err.contains("does not start its writable segment"), "{err}");
        // Outside every writable segment.
        let mut phdrs = fixed_good();
        phdrs[3] = (PT_GNU_RELRO, R, 0x40_1000, 0x1000);
        let err = check_fixed(&phdrs).unwrap_err();
        assert!(err.contains("outside every writable segment"), "{err}");
        // No run at all.
        let mut phdrs = fixed_good();
        phdrs.remove(3);
        let err = check_fixed(&phdrs).unwrap_err();
        assert!(err.contains("has no RELRO run (PT_GNU_RELRO)"), "{err}");
    }

    /// What the kernel's loader takes of a fixed-address file's addresses (`load_linked`,
    /// invariant M9): nothing below `EXEC_START` (address 0 is mapped in no program) and
    /// nothing above `EXEC_END` (the random zones begin there). `elfcheck static` says the
    /// same (Task 8's review, m4).
    #[test]
    fn fixed_stays_where_the_loader_takes_it() {
        use sumi_abi::layout::{EXEC_END, EXEC_START};
        let at = |base: u64| -> Vec<(u32, u32, u64, u64)> {
            fixed_good()
                .into_iter()
                .map(|(kind, flags, vaddr, memsz)| {
                    (
                        kind,
                        flags,
                        if vaddr == 0 {
                            0
                        } else {
                            vaddr - 0x40_0000 + base
                        },
                        memsz,
                    )
                })
                .collect()
        };
        let file_at = |base: u64| {
            let mut file = fixed_file(2, &at(base), None);
            file[24..32].copy_from_slice(&(base + 0x1000).to_le_bytes());
            file
        };
        assert_eq!(
            check(&file_at(EXEC_START), Kind::Fixed, INTERP_PATH),
            Ok(())
        );
        // The last segment ends 0x4800 past the base: from this base it ends below
        // `EXEC_END`; a page higher, past it.
        let last = EXEC_END - 0x5000;
        assert_eq!(check(&file_at(last), Kind::Fixed, INTERP_PATH), Ok(()));
        for base in [0, last + 0x1000] {
            let err = check(&file_at(base), Kind::Fixed, INTERP_PATH).unwrap_err();
            assert!(
                err.contains("outside the addresses a fixed-address file may have"),
                "{base:#x}: {err}"
            );
        }
    }

    #[test]
    fn fixed_wants_a_stack_header() {
        let mut phdrs = fixed_good();
        phdrs.pop();
        let err = check_fixed(&phdrs).unwrap_err();
        assert!(err.contains("PT_GNU_STACK"), "{err}");
        // What holds for every file holds here: no two segments on a page, no W+X.
        let mut phdrs = fixed_good();
        phdrs[1] = (PT_LOAD, R | X, 0x40_0800, 0x700);
        assert!(check_fixed(&phdrs).unwrap_err().contains("share a page"));
        let mut phdrs = fixed_good();
        phdrs[2].1 = R | W | X;
        assert!(
            check_fixed(&phdrs)
                .unwrap_err()
                .contains("writable and executable")
        );
    }
}
