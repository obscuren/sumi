//! The build's check of a position-independent program's layout (pre-flight A5; invariants
//! M9, P6): every program Sumi builds is a position-independent file the kernel's loader
//! accepts and the program's own start code (or, for a dynamic C program, musl's run-time
//! linker) can relocate.
//!
//! The linker scripts (`user/sumi-rt/user.ld` and its two siblings) name every section and
//! put them in one order, so that no two segments share a page and everything the relocator
//! writes lies in a writable segment. A section the script does not name is placed by the
//! linker's own rule, wherever that is; a compiler update that adds one could land it in the
//! wrong segment unseen. So the build looks at what the linker made, not at the script.
//!
//! The rules themselves live in `sumi_elf::layout` (phase 7.8 Task 8), one code for this
//! build and for `elfcheck`, which runs them on Sumi; this module is the build's names for
//! them, and its checks of whole images.
//!
//! Three kinds of file (phase 7.7 Task 6): a **static** one ([`check_layout`]: every Rust
//! program and the static C programs, laid out by a script), a **dynamic** C program
//! ([`check_layout_dynamic`]: it names the one run-time linker Sumi has, and is laid out by
//! the linker's own rules), and that **run-time linker** itself, `libc.so`
//! (the linker layout check). [`dynamic_table`] reads a file's dynamic section, for the
//! check of what `libc.so` leaves to be bound at run time (`musl::libc_so_binds_inside`).

/// The one path a dynamic program may name as its run-time linker (`PT_INTERP`): the
/// kernel's ABI constant, which `std`'s `Command` compares a program's with.
pub const INTERP_PATH: &str = sumi_abi::INTERP_PATH;

/// The programs that `appd` lets use the desktop because of their code (its `tool::Tool`), by
/// their paths in the system image, whether they are written yet or not. Each must be static:
/// the run-time linker loads what `LD_PRELOAD` names, and that code would then run under the
/// trusted name.
pub const TRUSTED: &[&str] = &["bin/open", "bin/tell", "bin/security"];

use sumi_elf::layout::{self, ET_DYN, Elf, Kind, PT_DYNAMIC, PT_LOAD, bytes, headers, interpreter};

/// Checks that `elf` is a position-independent program laid out as Sumi's loader and
/// relocator need; the error says what is wrong (the caller names the file):
///
/// - it is `ET_DYN` with no interpreter (`PT_INTERP`): a static-pie;
/// - no two `PT_LOAD` segments share a page (the loader's own rule, `sumi_elf`'s
///   `SegmentsOverlap`), and none is writable and executable;
/// - it has a dynamic section (`PT_DYNAMIC`), which lies inside a writable `PT_LOAD`, and so
///   does the run the linker marks read-only after relocation (`PT_GNU_RELRO`): the
///   relocator writes there;
/// - it has such a run, and the run is whole pages that are nothing else's: it starts its
///   writable segment, on a page boundary, and ends on a page boundary. The program's start
///   code takes write away from the run's whole pages once it has relocated itself
///   (`sumi_elf::reloc::relro_pages`, invariant M6; phase 7.7, pre-flight A9): a run that
///   ended inside a page would keep its last page writable, one that started inside its
///   segment would have writable data before it on its first page, and a file without a run
///   has nothing protected. The linker pads no run under a `SECTIONS` script, so the three
///   scripts do;
/// - it has a `PT_GNU_STACK` header (where a file's own main-stack size goes).
pub fn check_layout(elf: &[u8]) -> Result<(), String> {
    layout::check(elf, Kind::Static, INTERP_PATH)
}

/// Checks that `elf` is a dynamic C program as Sumi's loader and musl's run-time linker need
/// it (phase 7.7 Task 6; such a file is laid out by the linker's own rules, with no script).
/// As [`check_layout`], but:
///
/// - it names a run-time linker, and exactly the one Sumi has ([`INTERP_PATH`]): `std`'s
///   `Command` refuses any other name, and the kernel is given that one file or none;
/// - its first `PT_LOAD` begins at the file's first byte and holds the ELF header and the
///   whole program-header table, and it has a `PT_PHDR` header: the kernel hands the linker
///   the address of the file's headers in memory (`sumi_elf`'s `headers_vaddr`, or the
///   program does not start), and musl finds where the program is loaded only by comparing
///   that address with `PT_PHDR`'s;
/// - its RELRO run starts its writable segment but may start inside a page (the linker's
///   own layout; no two segments share a page, so the page's start is the segment's own):
///   musl's linker rounds the start down. It still ends on a page boundary.
#[cfg(test)]
pub fn check_layout_dynamic(elf: &[u8]) -> Result<(), String> {
    layout::check(elf, Kind::Dynamic, INTERP_PATH)
}

/// [`check_layout_dynamic`] for a file that names `interp` as its run-time linker instead of
/// [`INTERP_PATH`] (phase 7.7 Task 9: `cother`, the test program that does, to see what
/// `std`'s `Command` says of a linker Sumi does not have). Every other rule is the same.
pub fn check_layout_dynamic_naming(elf: &[u8], interp: &str) -> Result<(), String> {
    layout::check(elf, Kind::Dynamic, interp)
}

/// Checks that `elf` is a shared library as musl's run-time linker and Sumi's memory rules
/// need it (phase 7.7 Task 7). A library has the shape of the run-time linker's own file
/// (the linker layout check): position-independent from address 0, naming no run-time
/// linker, a dynamic section and a RELRO run in a writable segment, the run ending on a
/// page boundary (musl's linker makes its whole pages read-only: `mprotect`, which is the
/// kernel's `vm_protect`), no two segments on one page (each is mapped by whole pages:
/// the code from the image's own pages, the data as a copy), and a `PT_GNU_STACK` header.
pub fn check_layout_library(elf: &[u8]) -> Result<(), String> {
    layout::check(elf, Kind::Linker, INTERP_PATH)
}

/// Checks that `elf` is a fixed-address program as `tcc -static` writes one and Sumi's loader
/// runs it (phase 7.8 Task 8; [`Kind::Fixed`]): `ET_EXEC` that `sumi_elf::parse` accepts, no
/// interpreter, no dynamic section, every segment between `EXEC_START` and `EXEC_END` (what
/// the kernel's loader takes), its first `PT_LOAD` from the file's first byte holding the
/// program headers, no two segments on a page and none writable and executable, a RELRO run
/// that starts its writable segment and ends on a page boundary, and a `PT_GNU_STACK` header.
/// `tcc::check` runs it on what the Mac's TCC writes with `-static` (phase 7.8 Task 11).
#[cfg(test)]
pub fn check_layout_fixed(elf: &[u8]) -> Result<(), String> {
    layout::check(elf, Kind::Fixed, INTERP_PATH)
}

/// Checks every program of a ramdisk or of a system image (`programs`: `(path in it, built
/// file)`, as `image::ramdisk` and `image::sys_files` take them, each calling this for its own
/// list: phase 7.7 Task 4) that lies in `bin/`: each is position-independent and laid out
/// as its kind must be. A file that names a run-time linker (`PT_INTERP`) is checked as a
/// dynamic program ([`check_layout_dynamic`]: it must name the one path), every other as a
/// static-pie ([`check_layout`], which still refuses a `PT_INTERP`; pre-flight A7 of phase
/// 7.7). Plan 7.5b Task 4 (invariant M9, `every_image_program_is_pie`), the last of the three
/// toolchains' own checks: `exit_zero`, the one fixed-address test program, is embedded in
/// the ktest kernel and in no ramdisk, so no image holds an `ET_EXEC` file. A file that cannot
/// be read fails the check; a file outside `bin/` (a WAD, a configuration file) is not looked at.
pub fn every_image_program_is_pie(programs: &[(&str, std::path::PathBuf)]) -> Result<(), String> {
    check_image(programs).map(|_| ())
}

/// The four checks `cargo xtask` runs over every image (phase 7.7 Task 9, invariant B16),
/// by name; each is named in its own error. The first, second and fourth are made here over
/// the files of the image's `bin/` ([`check_image_bin`]); the third is the C library's own,
/// run when the sysroot is built ([`crate::musl::check`]), which prints its name.
pub const IMAGE_CHECKS: [&str; 4] = [
    "every_sys_bin_file_is_pie",
    "interpreters_are_the_one_path",
    "libc_so_has_no_raw_syscall",
    "first_load_holds_the_headers",
];

/// What [`check_image_bin`] looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageChecked {
    /// The files of `bin/`.
    pub files: usize,
    /// Of them, the ones that name a run-time linker.
    pub dynamic: usize,
}

/// [`check_image_bin`] over the built files `programs` (read from disk). An error too if
/// `programs` is not empty and none of them is in `bin/`: the checks would pass having
/// looked at nothing.
pub fn check_image(programs: &[(&str, std::path::PathBuf)]) -> Result<ImageChecked, String> {
    check_image_for(crate::guest::Guest::X86, programs)
}

pub fn check_image_for(
    guest: crate::guest::Guest,
    programs: &[(&str, std::path::PathBuf)],
) -> Result<ImageChecked, String> {
    let mut files = Vec::new();
    for (path, src) in programs.iter().filter(|(path, _)| is_in_bin(path)) {
        let elf = std::fs::read(src)
            .map_err(|e| format!("{path}: cannot read {}: {e}", src.display()))?;
        files.push((*path, elf));
    }
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (*p, b.as_slice())).collect();
    let checked = check_image_bin_for(guest, &refs)?;
    // Every image a build makes holds programs in `bin/` (the tools, at least); one that
    // was given files and none of them there was not looked at (the 7.7 fix wave).
    if checked.files == 0 && !programs.is_empty() {
        return Err(format!(
            "image checks: none of the image's {} files is in bin/, so nothing was checked",
            programs.len()
        ));
    }
    Ok(checked)
}

/// [`check_image_for`] over files already in memory (`(path in the image, bytes)`): the checks
/// of [`IMAGE_CHECKS`] made here, on those in `bin/` only, as for an image's own programs (a
/// file outside `bin/` is not looked at). No error for a list with none in `bin/`: the image
/// build's own call has checked its programs already (KuraFS 6M-1c, the files a test image adds
/// to `sys`).
pub fn check_image_bytes_for(
    guest: crate::guest::Guest,
    files: &[(&str, &[u8])],
) -> Result<ImageChecked, String> {
    check_image_bin_for(guest, files)
}

fn is_in_bin(path: &str) -> bool {
    path.starts_with("bin/")
}

/// The image checks of [`IMAGE_CHECKS`] over `files` (`(path in the image, bytes)`); only
/// those in `bin/` are looked at (a WAD, a configuration file and the test program that names
/// another linker are not). For each file, in this order:
///
/// 1. `every_sys_bin_file_is_pie`: it is `ET_DYN` (an `ET_EXEC` file would be loaded at a
///    fixed address);
/// 2. `interpreters_are_the_one_path`: if it has a `PT_INTERP`, that names exactly
///    [`INTERP_PATH`] (a file of the image that names another linker would not start: `std`'s
///    `Command` refuses it and the kernel is given that one file or none);
/// 3. `first_load_holds_the_headers`: if it is dynamic, its first `PT_LOAD` begins at the
///    file's first byte and holds the ELF header and the whole program-header table (the
///    run-time linker reads them in memory);
///
/// then the layout of its kind ([`check_layout_dynamic`], else [`check_layout`], pre-flight
/// A7). A program of [`TRUSTED`] must also be static. The first file to fail is the error,
/// with the check's name, if it has one, and the file's.
#[cfg(test)]
pub fn check_image_bin(files: &[(&str, &[u8])]) -> Result<ImageChecked, String> {
    check_image_bin_for(crate::guest::Guest::X86, files)
}

fn check_image_bin_for(
    guest: crate::guest::Guest,
    files: &[(&str, &[u8])],
) -> Result<ImageChecked, String> {
    let mut checked = ImageChecked {
        files: 0,
        dynamic: 0,
    };
    for &(path, elf) in files.iter().filter(|(path, _)| is_in_bin(path)) {
        let fail = |check: &str, what: String| format!("{check}: {path} {what}");
        let Elf {
            kind: e_type,
            phdrs,
            table_end,
        } = layout::headers_for(elf, guest.elf()).map_err(|e| format!("{path} {e}"))?;
        if e_type != ET_DYN {
            return Err(fail(
                IMAGE_CHECKS[0],
                format!("is not position-independent (e_type {e_type}, not ET_DYN)"),
            ));
        }
        let interp = interpreter(elf, &phdrs).map_err(|e| fail(IMAGE_CHECKS[1], e))?;
        if interp.is_some() && TRUSTED.contains(&path) {
            return Err(format!(
                "{path} is not static: LD_PRELOAD could put other code into a program that appd trusts"
            ));
        }
        if let Some(name) = &interp {
            if name != guest.interpreter() {
                return Err(fail(
                    IMAGE_CHECKS[1],
                    format!(
                        "names the interpreter {name:?} (PT_INTERP): Sumi has only {}",
                        guest.interpreter()
                    ),
                ));
            }
            let first = phdrs.iter().find(|p| p.kind == PT_LOAD);
            if !first.is_some_and(|p| p.offset == 0 && table_end <= p.filesz) {
                return Err(fail(
                    IMAGE_CHECKS[3],
                    "has no first segment that begins at the file's first byte and holds its program headers: the run-time linker could not read them in memory".into(),
                ));
            }
        }
        let kind = if interp.is_some() {
            Kind::Dynamic
        } else {
            Kind::Static
        };
        guest.layout(elf, kind).map_err(|e| format!("{path} {e}"))?;
        checked.files += 1;
        checked.dynamic += usize::from(interp.is_some());
    }
    Ok(checked)
}

/// Whether `elf` is a fixed-address file (`ET_EXEC`): the one test program built that way.
pub fn is_fixed_address(elf: &[u8]) -> Result<bool, String> {
    Ok(headers(elf)?.kind == 2)
}

/// What a file's dynamic section says of how it is bound at run time ([`dynamic_table`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DynamicTable {
    /// The libraries it needs (`DT_NEEDED`), by name.
    pub needed: Vec<String>,
    /// Whether it has relocations in read-only segments (`DT_TEXTREL`, or `DF_TEXTREL` in
    /// `DT_FLAGS`).
    pub textrel: bool,
    /// How many entries of its relocation tables (`DT_RELA`, `DT_JMPREL`) are relative
    /// (`R_X86_64_RELATIVE`): the base is added, no symbol is looked up.
    pub relative: usize,
    /// How many words its packed relative relocations take (`DT_RELR`).
    pub relr_words: usize,
    /// Every other entry of the two tables, in table order: its type and the name of the
    /// symbol it is against (empty for none).
    pub symbolic: Vec<(u32, String)>,
}

/// The name of the x86_64 relocation type `kind`, for a message.
pub fn relocation_name(kind: u32) -> String {
    match kind {
        1 => "R_X86_64_64".into(),
        5 => "R_X86_64_COPY".into(),
        6 => "R_X86_64_GLOB_DAT".into(),
        7 => "R_X86_64_JUMP_SLOT".into(),
        8 => "R_X86_64_RELATIVE".into(),
        16 => "R_X86_64_DTPMOD64".into(),
        17 => "R_X86_64_DTPOFF64".into(),
        18 => "R_X86_64_TPOFF64".into(),
        36 => "R_X86_64_TLSDESC".into(),
        37 => "R_X86_64_IRELATIVE".into(),
        other => format!("relocation type {other}"),
    }
}

/// Reads the dynamic section of `elf` (pre-flight A8 of phase 7.7: no tool, the file's own
/// bytes): the libraries it needs, whether it has text relocations, and its relocations
/// (`DT_RELA` and `DT_JMPREL`, each entry against the dynamic symbol table and its strings).
/// Addresses are turned into file offsets through the `PT_LOAD` headers. An error, never a
/// panic, for a file without a dynamic section or with a table that points outside it.
#[cfg(test)]
pub fn dynamic_table(elf: &[u8]) -> Result<DynamicTable, String> {
    dynamic_table_for(crate::guest::Guest::X86, elf)
}

pub fn dynamic_table_for(guest: crate::guest::Guest, elf: &[u8]) -> Result<DynamicTable, String> {
    let phdrs = layout::headers_for(elf, guest.elf())?.phdrs;
    let bad = |what: &str| format!("has a dynamic section whose {what} lies outside the file");
    let u32_at = |at: u64| {
        usize::try_from(at)
            .ok()
            .and_then(|at| bytes(elf, at))
            .map(u32::from_le_bytes)
    };
    let u64_at = |at: u64| {
        usize::try_from(at)
            .ok()
            .and_then(|at| bytes(elf, at))
            .map(u64::from_le_bytes)
    };
    // The file offset of the address `vaddr`, if a segment holds it in the file.
    let offset_of = |vaddr: u64| {
        phdrs.iter().find_map(|p| {
            (p.kind == PT_LOAD && p.vaddr <= vaddr && vaddr - p.vaddr < p.filesz)
                .then(|| p.offset.checked_add(vaddr - p.vaddr))
                .flatten()
        })
    };
    let section = phdrs
        .iter()
        .find(|p| p.kind == PT_DYNAMIC)
        .ok_or("has no dynamic section (PT_DYNAMIC)")?;
    let mut entries = Vec::new();
    for i in 0..section.filesz / 16 {
        let at = section
            .offset
            .checked_add(i * 16)
            .ok_or_else(|| bad("table"))?;
        let tag = u64_at(at).ok_or_else(|| bad("table"))?;
        let value = u64_at(at.saturating_add(8)).ok_or_else(|| bad("table"))?;
        if tag == 0 {
            break;
        }
        entries.push((tag, value));
    }
    let value = |tag: u64| entries.iter().find(|&&(t, _)| t == tag).map(|&(_, v)| v);
    const DT_NEEDED: u64 = 1;
    const DT_PLTRELSZ: u64 = 2;
    const DT_STRTAB: u64 = 5;
    const DT_SYMTAB: u64 = 6;
    const DT_RELA: u64 = 7;
    const DT_RELASZ: u64 = 8;
    const DT_REL: u64 = 17;
    const DT_PLTREL: u64 = 20;
    const DT_TEXTREL: u64 = 22;
    const DT_JMPREL: u64 = 23;
    const DT_FLAGS: u64 = 30;
    const DT_RELRSZ: u64 = 35;
    const DF_TEXTREL: u64 = 4;
    if value(DT_REL).is_some() || value(DT_PLTREL).is_some_and(|kind| kind != DT_RELA) {
        return Err("has relocations without addends (DT_REL): not x86_64's kind".into());
    }
    let strings = value(DT_STRTAB).and_then(offset_of);
    // The string at `index` of the string table.
    let string = |index: u64| -> Result<String, String> {
        let start = strings
            .and_then(|s| s.checked_add(index))
            .and_then(|s| usize::try_from(s).ok())
            .ok_or_else(|| bad("string table"))?;
        let rest = elf.get(start..).ok_or_else(|| bad("string table"))?;
        let len = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| bad("string table"))?;
        Ok(String::from_utf8_lossy(&rest[..len]).into_owned())
    };
    let symbols = value(DT_SYMTAB).and_then(offset_of);
    let mut table = DynamicTable {
        textrel: value(DT_TEXTREL).is_some()
            || value(DT_FLAGS).is_some_and(|flags| flags & DF_TEXTREL != 0),
        relr_words: value(DT_RELRSZ).map_or(0, |size| (size / 8) as usize),
        ..DynamicTable::default()
    };
    for &(tag, index) in &entries {
        if tag == DT_NEEDED {
            table.needed.push(string(index)?);
        }
    }
    // The two tables, as (address, bytes); the second only if the first does not hold it.
    let rela = value(DT_RELA).zip(value(DT_RELASZ));
    let plt = value(DT_JMPREL)
        .zip(value(DT_PLTRELSZ))
        .filter(|&(at, _)| !rela.is_some_and(|(start, len)| start <= at && at - start < len));
    for (start, len) in rela.into_iter().chain(plt) {
        let start = offset_of(start).ok_or_else(|| bad("relocation table"))?;
        for i in 0..len / 24 {
            let at = start
                .checked_add(i * 24 + 8)
                .ok_or_else(|| bad("relocation table"))?;
            let info = u64_at(at).ok_or_else(|| bad("relocation table"))?;
            let (kind, symbol) = (info as u32, info >> 32);
            if kind == guest.elf().relative() {
                table.relative += 1;
                continue;
            }
            let name = if symbol == 0 {
                String::new()
            } else {
                let at = symbols
                    .and_then(|s| s.checked_add(symbol.checked_mul(24)?))
                    .ok_or_else(|| bad("symbol table"))?;
                string(u64::from(u32_at(at).ok_or_else(|| bad("symbol table"))?))?
            };
            table.symbolic.push((kind, name));
        }
    }
    Ok(table)
}

/// Made-up files for the tests of this module, of `musl::libc_so_binds_inside` and of the
/// image's.
#[cfg(test)]
pub mod testing {
    /// A program as the linker scripts lay one out (static, position-independent): what an
    /// image's `bin/` may hold.
    pub fn static_pie() -> Vec<u8> {
        super::tests::build(3, &super::tests::good())
    }

    /// [`static_pie`] for `guest`'s machine.
    pub fn static_pie_for(guest: crate::guest::Guest) -> Vec<u8> {
        let mut elf = static_pie();
        elf[18..20].copy_from_slice(&guest.machine().to_le_bytes());
        elf
    }

    /// A shared object of one segment (the whole file, at address 0) with a dynamic section:
    /// the relocations `rela` (`DT_RELA`) and `plt` (`DT_JMPREL`), each `(type, symbol name)`
    /// (an empty name: no symbol), the needed libraries `needed`, text relocations if
    /// `textrel`, and three words of packed relative relocations.
    pub fn shared_object(
        rela: &[(u32, &str)],
        plt: &[(u32, &str)],
        needed: &[&str],
        textrel: bool,
    ) -> Vec<u8> {
        // The strings, and each one's index.
        let mut strings = vec![0u8];
        let mut index_of = |name: &str| {
            let at = strings.len() as u64;
            strings.extend_from_slice(name.as_bytes());
            strings.push(0);
            at
        };
        // The symbols (the first is the null symbol), and each relocation's.
        let mut symbols = vec![0u8; 24];
        let mut entries = |list: &[(u32, &str)]| {
            let mut table = Vec::new();
            for &(kind, name) in list {
                let symbol = if name.is_empty() {
                    0
                } else {
                    let mut entry = [0u8; 24];
                    entry[..4].copy_from_slice(&(index_of(name) as u32).to_le_bytes());
                    symbols.extend_from_slice(&entry);
                    symbols.len() as u64 / 24 - 1
                };
                table.extend_from_slice(&0x3000u64.to_le_bytes());
                table.extend_from_slice(&(symbol << 32 | u64::from(kind)).to_le_bytes());
                table.extend_from_slice(&0u64.to_le_bytes());
            }
            table
        };
        let (rela, plt) = (entries(rela), entries(plt));
        let needed: Vec<u64> = needed.iter().map(|name| index_of(name)).collect();
        // The file: the headers, then each table on a 16-byte boundary.
        let mut file = vec![0u8; 64 + 2 * 56];
        let place = |file: &mut Vec<u8>, bytes: &[u8]| {
            file.resize(file.len().next_multiple_of(16), 0);
            let at = file.len() as u64;
            file.extend_from_slice(bytes);
            at
        };
        let strings_at = place(&mut file, &strings);
        let symbols_at = place(&mut file, &symbols);
        let rela_at = place(&mut file, &rela);
        let plt_at = place(&mut file, &plt);
        let relr_at = place(&mut file, &[0u8; 24]);
        let mut dynamic: Vec<(u64, u64)> = needed.into_iter().map(|n| (1, n)).collect();
        dynamic.extend([
            (5, strings_at),
            (10, strings.len() as u64),
            (6, symbols_at),
            (11, 24),
            (7, rela_at),
            (8, rela.len() as u64),
            (9, 24),
            (23, plt_at),
            (2, plt.len() as u64),
            (20, 7),
            (36, relr_at),
            (35, 24),
            (30, if textrel { 8 | 4 } else { 8 }),
            (0, 0),
        ]);
        let dynamic: Vec<u8> = dynamic
            .iter()
            .flat_map(|&(tag, value)| [tag.to_le_bytes(), value.to_le_bytes()].concat())
            .collect();
        let dynamic_at = place(&mut file, &dynamic);
        let len = file.len() as u64;
        file[..4].copy_from_slice(b"\x7fELF");
        (file[4], file[5], file[6]) = (2, 1, 1);
        file[16..18].copy_from_slice(&3u16.to_le_bytes());
        file[18..20].copy_from_slice(&62u16.to_le_bytes());
        file[32..40].copy_from_slice(&64u64.to_le_bytes());
        file[54..56].copy_from_slice(&56u16.to_le_bytes());
        file[56..58].copy_from_slice(&2u16.to_le_bytes());
        // (type, flags, offset = address, size).
        for (i, (kind, flags, at, size)) in [
            (1u32, 6u32, 0, len),
            (2, 6, dynamic_at, dynamic.len() as u64),
        ]
        .into_iter()
        .enumerate()
        {
            let p = 64 + 56 * i;
            file[p..p + 4].copy_from_slice(&kind.to_le_bytes());
            file[p + 4..p + 8].copy_from_slice(&flags.to_le_bytes());
            file[p + 8..p + 16].copy_from_slice(&at.to_le_bytes());
            file[p + 16..p + 24].copy_from_slice(&at.to_le_bytes());
            file[p + 32..p + 40].copy_from_slice(&size.to_le_bytes());
            file[p + 40..p + 48].copy_from_slice(&size.to_le_bytes());
        }
        file
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_elf::layout::{PT_GNU_RELRO, PT_GNU_STACK, PT_INTERP, PT_PHDR};

    const R: u32 = 4;
    const W: u32 = 2;
    const X: u32 = 1;

    pub(super) fn build(e_type: u16, phdrs: &[(u32, u32, u64, u64)]) -> Vec<u8> {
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
    pub(super) fn good() -> Vec<(u32, u32, u64, u64)> {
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

    /// Phase 7.8 Task 8: the build's name for the fixed-address rules takes what `tcc -static`
    /// writes. The tree's one fixed-address test program (`exit_zero_exec`, `exec.ld`) has no
    /// RELRO run and no `PT_GNU_STACK` header, being laid out by a script of its own that
    /// predates both, so it is a hand-built file of the shape `tcc -static` gives (and `exit_zero_exec`'s own
    /// layout is refused).
    #[test]
    fn check_layout_fixed_takes_exit_zero() {
        let phdrs = [
            (PT_LOAD, R, 0x40_0000, 0x800),
            (PT_LOAD, R | X, 0x40_1000, 0x345),
            (PT_LOAD, R | W, 0x40_3000, 0x1800),
            (PT_GNU_RELRO, R, 0x40_3000, 0x1000),
            (PT_GNU_STACK, R | W, 0, 0),
        ];
        let mut file = build(2, &phdrs);
        file[24..32].copy_from_slice(&0x40_1000u64.to_le_bytes());
        file[64 + 32..64 + 40].copy_from_slice(&0x800u64.to_le_bytes());
        file.resize(0x800, 0);
        assert_eq!(check_layout_fixed(&file), Ok(()));
        // A position-independent file is not one; and a fixed-address one is no static-pie.
        assert!(check_layout_fixed(&build(3, &phdrs)).is_err());
        assert!(check_layout(&file).is_err());
        // What `exec.ld` lays out (three segments from 0x400000, no headers in the first, no
        // RELRO run, no stack header) is refused.
        let mut exec = build(2, &phdrs[..3]);
        exec[24..32].copy_from_slice(&0x40_1000u64.to_le_bytes());
        let err = check_layout_fixed(&exec).unwrap_err();
        assert!(err.contains("begins at the file's first byte"), "{err}");
    }

    /// The build's own question of a file: is it a fixed-address one (the rules themselves are
    /// `sumi_elf::layout`'s, with their tests).
    #[test]
    fn a_fixed_address_file_is_known() {
        assert_eq!(is_fixed_address(&build(2, &good())), Ok(true));
        assert_eq!(is_fixed_address(&build(3, &good())), Ok(false));
        let err = check_layout(&build(2, &good())).unwrap_err();
        assert!(err.contains("not position-independent"), "{err}");
    }

    /// The test's scratch folder, under the build's own `target/` (as `image.rs`'s tests): the
    /// test empties it when it starts and removes it when it has passed (review of Task 4,
    /// m-9: it used to leave its files in the system's temporary folder).
    fn scratch() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/xtask-tests/pie")
    }

    /// The files `files` (`(name, e_type)`) written into the folder `tag` of [`scratch`], each
    /// with the layout [`good`]: `(ramdisk path, file)` as an image's program list has them.
    fn bin_folder(tag: &str, files: &[(&str, u16)]) -> Vec<(String, std::path::PathBuf)> {
        let dir = scratch().join(tag);
        std::fs::create_dir_all(&dir).unwrap();
        files
            .iter()
            .map(|&(name, e_type)| {
                let path = dir.join(name);
                std::fs::write(&path, build(e_type, &good())).unwrap();
                (format!("bin/{name}"), path)
            })
            .collect()
    }

    /// Pre-flight A5, plan 7.5b Task 4: every program a ramdisk or a system image holds in `bin/` is a
    /// static-pie; a fixed-address one (`ET_EXEC`) fails the check and is named.
    #[test]
    fn every_image_program_is_pie_finds_an_exec() {
        let _ = std::fs::remove_dir_all(scratch());
        let pie = bin_folder("ok", &[("init", 3), ("chello", 3)]);
        let refs: Vec<(&str, std::path::PathBuf)> =
            pie.iter().map(|(n, p)| (n.as_str(), p.clone())).collect();
        assert_eq!(every_image_program_is_pie(&refs), Ok(()));

        let mixed = bin_folder("exec", &[("init", 3), ("fixed", 2), ("chello", 3)]);
        let refs: Vec<(&str, std::path::PathBuf)> =
            mixed.iter().map(|(n, p)| (n.as_str(), p.clone())).collect();
        let err = every_image_program_is_pie(&refs).unwrap_err();
        assert!(
            err.contains("bin/fixed") && err.contains("not position-independent"),
            "{err}"
        );
        // Only `bin/` is looked at: a file elsewhere (a WAD, a config) is not an ELF.
        let other = scratch().join("console.conf");
        std::fs::write(&other, b"not an elf").unwrap();
        let mut with_conf = refs.clone();
        with_conf.retain(|(n, _)| *n != "bin/fixed");
        with_conf.push(("etc/console.conf", other));
        assert_eq!(every_image_program_is_pie(&with_conf), Ok(()));
        // A missing file is an error, not a pass.
        let gone = [(
            "bin/gone",
            std::path::PathBuf::from("/nonexistent/sumi-pie"),
        )];
        assert!(every_image_program_is_pie(&gone).is_err());
        // The 7.7 fix wave (Task 9's review, m4): an image that was given files and has none
        // in `bin/` fails, where it passed with "0 files" looked at (a wrong prefix in
        // `is_in_bin` would have passed every image so). An image given no file at all, as
        // the tests of the image's other parts make, has nothing to look at.
        let no_bin = [with_conf.last().expect("the config file").clone()];
        let e = check_image(&no_bin).unwrap_err();
        assert!(
            e.contains("none of the image's 1 files is in bin/")
                && e.contains("nothing was checked"),
            "{e}"
        );
        assert_eq!(
            check_image(&[]),
            Ok(ImageChecked {
                files: 0,
                dynamic: 0
            })
        );
        assert_eq!(check_image(&with_conf).map(|c| c.files), Ok(2));
        std::fs::remove_dir_all(scratch()).unwrap();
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

    /// Pre-flight A7 of phase 7.7: an image's `bin/` holds both kinds, each checked by its
    /// own rule; a `PT_INTERP` does not make a file pass with less.
    #[test]
    fn image_check_takes_both_kinds() {
        // A folder of its own: `every_image_program_is_pie_finds_an_exec` empties `scratch`.
        let dir = scratch().with_file_name("pie-kinds");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let put = |name: &str, bytes: Vec<u8>| {
            let file = dir.join(name);
            std::fs::write(&file, bytes).unwrap();
            file
        };
        let check = |file: &std::path::Path| every_image_program_is_pie(&[("bin/x", file.into())]);
        // A static file and a dynamic one.
        let both = [
            ("bin/static", put("static", build(3, &good()))),
            (
                "bin/dynamic",
                put("dynamic", build_file(3, &dynamic_good(), Some(&path()))),
            ),
        ];
        assert_eq!(every_image_program_is_pie(&both), Ok(()));
        // A static file with a `PT_INTERP` patched in, naming another linker: refused, by
        // the dynamic rule.
        let other = put(
            "other",
            build_file(3, &good(), Some(b"/lib/ld-linux.so.2\0")),
        );
        let err = check(&other).unwrap_err();
        assert!(
            err.contains("bin/x") && err.contains("/lib/ld-linux.so.2"),
            "{err}"
        );
        // Naming the right one, it must still be a dynamic program in the rest: here its
        // headers are not in its first segment (as `build` makes a file).
        let mut phdrs = good();
        phdrs.push((PT_INTERP, R, 0x200, 0x1d));
        let mut half = build(3, &phdrs);
        half.resize(0x200, 0);
        half.extend_from_slice(&path());
        let at = 64 + 56 * (phdrs.len() - 1);
        half[at + 8..at + 16].copy_from_slice(&0x200u64.to_le_bytes());
        half[at + 32..at + 40].copy_from_slice(&0x1du64.to_le_bytes());
        let err = check(&put("half", half.clone())).unwrap_err();
        assert!(err.contains("holds its program headers"), "{err}");
        // And the static rule did not loosen: it refuses every file with a `PT_INTERP`.
        assert!(check_layout(&half).unwrap_err().contains("PT_INTERP"));
        // A dynamic layout without the header is a static file with a RELRO run that starts
        // inside a page.
        let plain = put("plain", build_file(3, &dynamic_good(), None));
        assert!(check(&plain).unwrap_err().contains("page boundary"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The files `(path, bytes)` through [`check_image_bin`].
    fn image_of(files: &[(&str, Vec<u8>)]) -> Result<ImageChecked, String> {
        let refs: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (*p, b.as_slice())).collect();
        check_image_bin(&refs)
    }

    const OTHER: &[u8] = b"/sys/lib/ld-other.so.1\0";

    /// Phase 7.7 Task 9: an image of static and dynamic programs passes the three checks over
    /// its `bin/`, which count what they looked at; a file outside `bin/` is not looked at
    /// (`share/test/cother` names another linker on purpose).
    #[test]
    fn a_good_image_passes_the_bin_checks() {
        let files = [
            ("bin/fude", build(3, &good())),
            ("bin/chello", build_file(3, &dynamic_good(), Some(&path()))),
            ("bin/cterm", build_file(3, &dynamic_good(), Some(&path()))),
            (
                "share/test/cother",
                build_file(3, &dynamic_good(), Some(OTHER)),
            ),
            ("etc/image", b"not an elf".to_vec()),
        ];
        assert_eq!(
            image_of(&files),
            Ok(ImageChecked {
                files: 3,
                dynamic: 2
            })
        );
        assert_eq!(
            IMAGE_CHECKS,
            [
                "every_sys_bin_file_is_pie",
                "interpreters_are_the_one_path",
                "libc_so_has_no_raw_syscall",
                "first_load_holds_the_headers"
            ]
        );
    }

    /// Phase 7.7 Task 9: a file of `bin/` with a `PT_INTERP` that is not the one path (here
    /// `chello`, patched to name `ld-other`) fails `interpreters_are_the_one_path`, and the
    /// error names the check, the file and the path it names.
    #[test]
    fn another_interpreter_fails_the_check() {
        let patched = build_file(3, &dynamic_good(), Some(OTHER));
        let err = image_of(&[("bin/chello", patched.clone())]).unwrap_err();
        assert!(
            err.contains("interpreters_are_the_one_path")
                && err.contains("bin/chello")
                && err.contains("/sys/lib/ld-other.so.1"),
            "{err}"
        );
        // A linker with a name that only starts like the one: also refused.
        let near = build_file(3, &dynamic_good(), Some(b"/sys/lib/ld-musl-x86_64.so.1x\0"));
        assert!(image_of(&[("bin/x", near)]).is_err());
        // The same bytes outside `bin/` are not looked at; `cother` is built so.
        assert_eq!(
            image_of(&[("share/test/cother", patched.clone())]),
            Ok(ImageChecked {
                files: 0,
                dynamic: 0
            })
        );
        // And the file's own build check takes that name, and no other.
        assert_eq!(
            check_layout_dynamic_naming(&patched, "/sys/lib/ld-other.so.1"),
            Ok(())
        );
        assert!(check_layout_dynamic(&patched).is_err());
        let musl = build_file(3, &dynamic_good(), Some(&path()));
        assert!(check_layout_dynamic_naming(&musl, "/sys/lib/ld-other.so.1").is_err());
    }

    /// The run-time linker obeys `LD_PRELOAD`, so a dynamic program could run other code under
    /// the name that `appd` trusts. Being static is all that keeps that out, so the image is
    /// not made without it.
    #[test]
    fn programs_that_appd_trusts_are_static() {
        assert_eq!(TRUSTED, ["bin/open", "bin/tell", "bin/security"]);
        let dynamic = build_file(3, &dynamic_good(), Some(&path()));
        // Any other program may be dynamic.
        assert!(image_of(&[("bin/other", dynamic.clone())]).is_ok());
        for program in TRUSTED {
            assert!(image_of(&[(*program, build(3, &good()))]).is_ok());
            let err = image_of(&[(*program, dynamic.clone())]).unwrap_err();
            assert!(err.contains(program) && err.contains("LD_PRELOAD"), "{err}");
        }
    }

    /// Phase 7.7 Task 9: an `ET_EXEC` file in `bin/` fails `every_sys_bin_file_is_pie`, named.
    #[test]
    fn an_et_exec_in_sys_bin_fails_the_check() {
        let files = [
            ("bin/fude", build(3, &good())),
            ("bin/fixed", build(2, &good())),
        ];
        let err = image_of(&files).unwrap_err();
        assert!(
            err.contains("every_sys_bin_file_is_pie")
                && err.contains("bin/fixed")
                && err.contains("ET_DYN"),
            "{err}"
        );
        // A dynamic file at a fixed address is no better.
        let exec = build_file(2, &dynamic_good(), Some(&path()));
        let err = image_of(&[("bin/dyn", exec)]).unwrap_err();
        assert!(err.contains("every_sys_bin_file_is_pie"), "{err}");
    }

    /// Phase 7.7 Task 9: every dynamic file's first load holds the ELF header and the whole
    /// program-header table (`first_load_holds_the_headers`); a static file's need not.
    #[test]
    fn first_load_holds_the_headers_of_every_dynamic_file() {
        let mut moved = build_file(3, &dynamic_good(), Some(&path()));
        let first = 64 + 56 * 2;
        moved[first + 8..first + 16].copy_from_slice(&0x1000u64.to_le_bytes());
        let err = image_of(&[("bin/a", moved)]).unwrap_err();
        assert!(
            err.contains("first_load_holds_the_headers") && err.contains("bin/a"),
            "{err}"
        );
        let mut short = build_file(3, &dynamic_good(), Some(&path()));
        short[first + 32..first + 40].copy_from_slice(&0x237u64.to_le_bytes());
        let err = image_of(&[("bin/b", short)]).unwrap_err();
        assert!(err.contains("first_load_holds_the_headers"), "{err}");
        // A file that names no linker, or is cut short, is an error and not a pass.
        assert!(image_of(&[("bin/c", b"\x7fELF".to_vec())]).is_err());
    }

    /// Pre-flight A8 of phase 7.7: the dynamic section, read from the file's own bytes.
    #[test]
    fn dynamic_table_reads_what_is_left_to_bind() {
        use super::testing::shared_object;
        let file = shared_object(
            &[(8, ""), (6, "environ"), (8, ""), (1, "foo")],
            &[(7, "malloc")],
            &["libm.so"],
            false,
        );
        let table = dynamic_table(&file).unwrap();
        assert_eq!(table.relative, 2);
        assert_eq!(
            table.symbolic,
            [
                (6, "environ".into()),
                (1, "foo".into()),
                (7, "malloc".into())
            ]
        );
        assert_eq!(table.needed, ["libm.so"]);
        assert!(!table.textrel);
        assert_eq!(table.relr_words, 3);
        assert!(
            dynamic_table(&shared_object(&[], &[], &[], true))
                .unwrap()
                .textrel
        );
        let empty = dynamic_table(&shared_object(&[], &[], &[], false)).unwrap();
        assert_eq!(
            empty,
            DynamicTable {
                relr_words: 3,
                ..DynamicTable::default()
            }
        );
        assert_eq!(relocation_name(6), "R_X86_64_GLOB_DAT");
        assert_eq!(relocation_name(7), "R_X86_64_JUMP_SLOT");
        // A file cut anywhere is an error or a shorter answer, never a panic; a file with
        // no dynamic section is an error.
        for n in 0..file.len() {
            let _ = dynamic_table(&file[..n]);
        }
        assert!(dynamic_table(&file[..200]).is_err());
        assert!(dynamic_table(&build(3, &[(PT_LOAD, R, 0, 0x800)])).is_err());
    }
}
