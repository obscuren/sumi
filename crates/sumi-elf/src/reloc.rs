//! The relocator a position-independent program runs on itself (invariant P6).
//!
//! The kernel places a position-independent program (`ET_DYN`) at a base it picks at random
//! and maps its segments there, changing no byte of them. Every pointer the file holds in
//! its data (a `&'static str` in a table, a function pointer, a vtable entry) was written by
//! the linker as if the base were 0, with an entry in a relocation table saying so. Before
//! anything reads such a pointer, the program's own start code calls [`relocate`], which
//! walks those tables and adds the base to each place they name.
//!
//! A self-contained file (static-pie: no shared libraries, no symbols to look up) has only
//! *relative* relocations, in two tables its dynamic section (`_DYNAMIC`) names:
//!
//! - `DT_RELA`: entries of 24 bytes `(offset, info, addend)`; for the one type accepted,
//!   `R_X86_64_RELATIVE`, the word at `base + offset` becomes `base + addend`;
//! - `DT_RELR` (the packed form, `-z pack-relative-relocs`): 8-byte entries. An even entry is
//!   an offset: the word at `base + offset` gains the base, and the next 63 words after it
//!   are what a following bitmap covers. An odd entry is a bitmap: bit `i` (1 to 63) set
//!   means the word `i - 1` words into the covered run gains the base; the run then moves on
//!   by 63 words.
//!
//! Any other relocation type is refused ([`RelocError::Unsupported`]): it would need a
//! symbol or a thread-local offset, which a self-contained file never asks for. The program
//! then ends with [`EXIT_BAD_RELOCATION`].
//!
//! One file is not self-contained and still relocates itself: `libc.so`, the C library and
//! the run-time linker in one (phase 7.7). Its start applies only the relative entries
//! ([`relocate_relative`]) and leaves the few against symbols to the linker's next stage.
//!
//! # What this code may not do
//!
//! It runs before relocation, so it must not itself read a relocated pointer, and it has no
//! way to report anything: it must not panic (a panic message is reached through relocated
//! pointers). So it uses raw pointer reads and writes (`read_unaligned`, `write_unaligned`:
//! no alignment check to fail), wrapping arithmetic, no slice, no indexing, no formatting, no
//! `static`. The same rule binds the C-ABI wrapper each runtime's `_start` calls
//! (`relocate_or_exit` in `sumi-rt`, `std`'s start file and `sumi-posix`).
//!
//! Nor may it be *called* through a relocated pointer, and a plain call from another crate
//! would be: these programs are built without a procedure linkage table, so the compiler
//! calls a function of another crate through the table of addresses (the GOT), whose entries
//! are among the words still to be relocated. So [`relocate`] is `#[inline(always)]`: its
//! code becomes part of the wrapper, which `_start` reaches with a direct `call` written in
//! assembly, in the wrapper's own crate. The wrapper is `#[inline(never)]` and does nothing
//! else. (A program whose wrapper did call through the table dies at its first instruction
//! after `_start`, at the unrelocated address: every test that runs a program checks this.)
//!
//! One relocator serves `sumi-rt`, `std` and `sumi-posix`, and it is host-tested here on a
//! pretend image.
//!
//! # After relocation: RELRO
//!
//! What the relocator wrote is never written again, and the linker says where it lies: the
//! `PT_GNU_RELRO` program header, a run of the file "read-only after relocation". Each
//! runtime's start therefore takes write away from that run once [`relocate`] has returned
//! (`vm_protect`, invariant M6): [`relro_pages`] reads the run from the program's own
//! headers and gives the whole pages to protect; a start that cannot protect them ends the
//! program with [`EXIT_RELRO`].

/// The exit code of a program whose relocations could not be applied: [`relocate`] failed in
/// its start code, before `main`. (101 is a panic, 102 no memory for the start-up message.)
pub const EXIT_BAD_RELOCATION: i64 = 103;

/// The exit code of a program whose start code could not take write away from its RELRO run
/// ([`relro_pages`], `vm_protect`), after relocation and before `main`: the file's header
/// names pages the program does not have. (Invariant M6.)
pub const EXIT_RELRO: i64 = 104;

/// The most entries of a dynamic table [`relocate`] reads before it gives up on finding the
/// table's end: a self-contained file has about fifteen.
pub const DYNAMIC_MAX: usize = 1024;

/// Why [`relocate`] stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocError {
    /// A relocation of this type (the low 32 bits of a `DT_RELA` entry's `info`), which is
    /// not `R_X86_64_RELATIVE`. Entries before it were applied.
    Unsupported(u32),
    /// The dynamic table has no end within [`DYNAMIC_MAX`] entries, a table's size is given
    /// without the table or is no whole number of entries, an entry size is not the one this
    /// format has (24 bytes, or 8 for the packed table), or the packed table begins with a
    /// bitmap. Nothing was written.
    Malformed,
}

const DT_NULL: u64 = 0;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_RELRSZ: u64 = 35;
const DT_RELR: u64 = 36;
const DT_RELRENT: u64 = 37;
const RELATIVE: u32 = crate::Machine::TARGET.relative();
/// The size of a `DT_RELA` entry.
const RELA_ENTRY: u64 = 24;
/// The size of a `DT_RELR` entry.
const RELR_ENTRY: u64 = 8;

/// Applies the relative relocations of the image loaded at `base`, whose dynamic table is at
/// `dynamic` (see the module docs). A null `dynamic` does nothing: a fixed-address program
/// has no dynamic table, and its weak `_DYNAMIC` is 0.
///
/// Sizes are checked before anything is written. An entry of another type ends the walk
/// with `Unsupported`; the caller ends the program ([`EXIT_BAD_RELOCATION`]).
///
/// # Safety
/// `dynamic` is null, or the address of the running image's own dynamic table, and `base`
/// the address that image was loaded at; the tables it names are readable and every place
/// they name is writable (the linker keeps relocated data out of read-only segments, `-z
/// text`); nothing else reads or writes the image meanwhile (the program's first thread
/// calls this once, before anything else runs).
// Always inlined: a call from another crate would go through the not yet relocated table of
// addresses (module docs).
#[inline(always)]
pub unsafe fn relocate(base: usize, dynamic: *const u64) -> Result<(), RelocError> {
    // SAFETY: the caller's contract is `apply`'s.
    unsafe { apply(base, dynamic, false) }
}

/// As [`relocate`], for a shared object that is its own run-time linker (`libc.so`, phase
/// 7.7): applies the relative relocations and **leaves every entry of another type as it
/// is**. Such a file also has relocations against symbols (the few it lets a program
/// replace: `environ`, `malloc`, …), which its linker applies in its next stage, once it can
/// look symbols up; that stage skips the relative ones, so none is applied twice. Only a
/// malformed table is an error ([`RelocError::Malformed`], nothing written).
///
/// The same rules bind it as [`relocate`] (module docs): always inlined, no panic, no
/// relocated pointer read.
///
/// # Safety
/// As for [`relocate`].
#[inline(always)]
pub unsafe fn relocate_relative(base: usize, dynamic: *const u64) -> Result<(), RelocError> {
    // SAFETY: the caller's contract is `apply`'s.
    unsafe { apply(base, dynamic, true) }
}

/// The walk behind [`relocate`] and [`relocate_relative`]: an entry of another type than the
/// relative one is skipped if `skip_others`, else it ends the walk with `Unsupported`.
///
/// # Safety
/// As for [`relocate`].
#[inline(always)]
unsafe fn apply(base: usize, dynamic: *const u64, skip_others: bool) -> Result<(), RelocError> {
    if dynamic.is_null() {
        return Ok(());
    }
    let base = base as u64;
    let (mut rela, mut have_rela, mut rela_size, mut rela_entry) = (0u64, false, 0u64, 0u64);
    let (mut relr, mut have_relr, mut relr_size, mut relr_entry) = (0u64, false, 0u64, 0u64);
    let mut entry = dynamic;
    let mut read = 0usize;
    loop {
        if read == DYNAMIC_MAX {
            return Err(RelocError::Malformed);
        }
        // SAFETY: the caller's contract: `entry` is inside the dynamic table, which ends
        // with a `DT_NULL` entry not yet seen.
        let (tag, value) = unsafe {
            (
                entry.read_unaligned(),
                entry.wrapping_add(1).read_unaligned(),
            )
        };
        if tag == DT_NULL {
            break;
        } else if tag == DT_RELA {
            rela = value;
            have_rela = true;
        } else if tag == DT_RELASZ {
            rela_size = value;
        } else if tag == DT_RELAENT {
            rela_entry = value;
        } else if tag == DT_RELR {
            relr = value;
            have_relr = true;
        } else if tag == DT_RELRSZ {
            relr_size = value;
        } else if tag == DT_RELRENT {
            relr_entry = value;
        }
        entry = entry.wrapping_add(2);
        read = read.wrapping_add(1);
    }
    // Both tables' sizes before either is applied. A table of size 0 has no entry to read.
    if rela_size != 0 && (!have_rela || rela_entry != RELA_ENTRY || rela_size % RELA_ENTRY != 0) {
        return Err(RelocError::Malformed);
    }
    if relr_size != 0 && (!have_relr || relr_entry != RELR_ENTRY || relr_size % RELR_ENTRY != 0) {
        return Err(RelocError::Malformed);
    }

    // The packed table: an address, then bitmaps for the words after it.
    let mut entry = base.wrapping_add(relr) as *const u64;
    let mut left = relr_size / RELR_ENTRY;
    // The offset of the word the next bitmap's first bit names, once an address was seen.
    let (mut run, mut have_run) = (0u64, false);
    while left != 0 {
        // SAFETY: the caller's contract: the table is `relr_size` bytes of the image.
        let value = unsafe { entry.read_unaligned() };
        if value & 1 == 0 {
            // SAFETY: the caller's contract: a place the table names is writable.
            unsafe { add_base(base, value) };
            run = value.wrapping_add(8);
            have_run = true;
        } else {
            if !have_run {
                return Err(RelocError::Malformed);
            }
            let mut bits = value >> 1;
            let mut offset = run;
            while bits != 0 {
                if bits & 1 != 0 {
                    // SAFETY: as above.
                    unsafe { add_base(base, offset) };
                }
                bits >>= 1;
                offset = offset.wrapping_add(8);
            }
            run = run.wrapping_add(63 * 8);
        }
        entry = entry.wrapping_add(1);
        left = left.wrapping_sub(1);
    }

    // The table with addends.
    let mut entry = base.wrapping_add(rela) as *const u64;
    let mut left = rela_size / RELA_ENTRY;
    while left != 0 {
        // SAFETY: the caller's contract: the table is `rela_size` bytes of the image.
        let (offset, info, addend) = unsafe {
            (
                entry.read_unaligned(),
                entry.wrapping_add(1).read_unaligned(),
                entry.wrapping_add(2).read_unaligned(),
            )
        };
        let kind = info as u32;
        if kind == RELATIVE {
            let place = base.wrapping_add(offset) as *mut u64;
            // SAFETY: the caller's contract: a place the table names is writable.
            unsafe { place.write_unaligned(base.wrapping_add(addend)) };
        } else if !skip_others {
            return Err(RelocError::Unsupported(kind));
        }
        entry = entry.wrapping_add(3);
        left = left.wrapping_sub(1);
    }
    Ok(())
}

/// The pages a running program's start code makes read-only once [`relocate`] is done
/// (invariant M6): the whole pages of the run its linker marked so (`PT_GNU_RELRO`: the
/// relocated constants, the dynamic section, the table of addresses), as addresses, first and
/// one past the last. Read from the program's own headers in memory at `ehdr`.
///
/// Both ends round **down** to a page. The end, because what follows the run in its last
/// page may be data the program writes; Sumi's linker scripts end the run on a page
/// boundary, and the build checks it (`xtask`'s `check_layout`), so nothing is left out
/// there. The start, because a file laid out without a script begins the run where its
/// segment begins, inside a page whose bytes before it are no segment's (no two segments
/// share a page); with a script it is on a page boundary already.
///
/// `None`, which protects nothing and is no error: a null `ehdr` (a fixed-address file
/// linked without its headers in a segment), headers that are not ELF's, a file without the
/// header, and a run that holds no whole page. A position-independent file's addresses count
/// from `ehdr`; a fixed-address file's are taken as they are.
///
/// Unlike [`relocate`] this is ordinary code (it runs after relocation): it need not be
/// inlined, and it reads the headers as a slice.
///
/// # Safety
/// `ehdr` is null, or the address the running program's file was loaded at (the linker's
/// `__ehdr_start`), with the file's ELF header and program-header table mapped readable
/// from there, as Sumi's linker scripts place them.
pub unsafe fn relro_pages(ehdr: *const u8) -> Option<(usize, usize)> {
    const PAGE: u64 = 4096;
    if ehdr.is_null() {
        return None;
    }
    // SAFETY: the caller's contract: the ELF header's 64 bytes are mapped readable there,
    // and nothing writes them.
    let len =
        crate::headers_len(unsafe { core::slice::from_raw_parts(ehdr, crate::EHDR_SIZE) }).ok()?;
    // SAFETY: as above, for the header and the table it names (`len` bytes, at most
    // `HEADERS_MAX`), which the first segment holds.
    let (kind, vaddr, memsz) = crate::relro_run(unsafe { core::slice::from_raw_parts(ehdr, len) })?;
    let base = match kind {
        crate::ElfKind::Dyn => ehdr.addr() as u64,
        crate::ElfKind::Exec => 0,
    };
    let first = base.checked_add(vaddr)?;
    let (start, end) = (first & !(PAGE - 1), first.checked_add(memsz)? & !(PAGE - 1));
    if start >= end {
        return None;
    }
    Some((usize::try_from(start).ok()?, usize::try_from(end).ok()?))
}

/// Adds `base` to the word at `base + offset`.
///
/// # Safety
/// That word is writable, and nothing else accesses it meanwhile.
#[inline(always)]
unsafe fn add_base(base: u64, offset: u64) {
    let place = base.wrapping_add(offset) as *mut u64;
    // SAFETY: the caller's contract.
    unsafe { place.write_unaligned(place.read_unaligned().wrapping_add(base)) };
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;

    const DT_NULL: u64 = 0;
    const DT_RELA: u64 = 7;
    const DT_RELASZ: u64 = 8;
    const DT_RELAENT: u64 = 9;
    const DT_RELRSZ: u64 = 35;
    const DT_RELR: u64 = 36;
    const DT_RELRENT: u64 = 37;
    const RELATIVE: u64 = 8;

    /// A pretend image: `words` 8-byte words, each holding its own index (so a word that
    /// changed shows), with tables written over some of them. Offsets in it are byte offsets
    /// from its first word, as a position-independent file's addresses count from 0.
    struct Image {
        words: Vec<u64>,
    }

    impl Image {
        fn new(words: usize) -> Image {
            Image {
                words: (0..words as u64).collect(),
            }
        }

        fn base(&self) -> usize {
            self.words.as_ptr() as usize
        }

        /// Writes `table` at word `at`; returns its byte offset.
        fn put(&mut self, at: usize, table: &[u64]) -> u64 {
            self.words[at..at + table.len()].copy_from_slice(table);
            at as u64 * 8
        }

        /// Runs the relocator with the dynamic table at word `dynamic`.
        fn relocate(&mut self, dynamic: usize) -> Result<(), RelocError> {
            let base = self.words.as_mut_ptr();
            // SAFETY: every test's tables name only words of `self.words`, which nothing
            // else reads or writes meanwhile.
            unsafe { relocate(base as usize, base.add(dynamic)) }
        }
    }

    /// A `Rela` entry of the relative type: the word at `offset` becomes base + `addend`.
    fn rela(offset: u64, addend: u64) -> [u64; 3] {
        [offset, RELATIVE, addend]
    }

    #[test]
    fn relative_rela_applied() {
        let mut image = Image::new(128);
        // Words 3, 10 and 20 are relocated; the table is at word 40, the dynamic at 64.
        let table = [
            rela(3 * 8, 0x1234),
            rela(10 * 8, 0),
            rela(20 * 8, 0xffff_0000),
        ]
        .concat();
        let rela_at = image.put(40, &table);
        image.put(
            64,
            &[
                // Tags the relocator does not know are skipped.
                0x6fff_fff9,
                3,
                DT_RELA,
                rela_at,
                DT_RELASZ,
                72,
                DT_RELAENT,
                24,
                DT_NULL,
                0,
            ],
        );
        let before = image.words.clone();
        assert_eq!(image.relocate(64), Ok(()));
        let base = image.base() as u64;
        for (i, (&now, &was)) in image.words.iter().zip(&before).enumerate() {
            let want = match i {
                3 => base + 0x1234,
                10 => base,
                20 => base + 0xffff_0000,
                _ => was,
            };
            assert_eq!(now, want, "word {i}");
        }
    }

    #[test]
    fn rela_at_an_odd_address_applied() {
        // A relative relocation may name any address, not only an aligned one.
        let mut image = Image::new(64);
        image.words[5] = 0;
        image.words[6] = 0;
        let rela_at = image.put(20, &rela(5 * 8 + 3, 0x10));
        image.put(
            32,
            &[DT_RELA, rela_at, DT_RELASZ, 24, DT_RELAENT, 24, DT_NULL, 0],
        );
        assert_eq!(image.relocate(32), Ok(()));
        let want = image.base() as u64 + 0x10;
        let bytes: Vec<u8> = image.words[5..7]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        assert_eq!(bytes[3..11], want.to_le_bytes());
        assert!(bytes[..3].iter().chain(&bytes[11..]).all(|&b| b == 0));
    }

    #[test]
    fn relr_bitmap_applied() {
        let mut image = Image::new(256);
        // An address entry for word 2; a bitmap for the 63 words after it (3..=65) picking
        // words 3, 5 and 65; a second bitmap for the next 63 (66..=128) picking 66 and 128;
        // then a new address entry for word 200 and a bitmap picking 202.
        let table = [
            2 * 8,
            1 | (1 << 1) | (1 << 3) | (1 << 63),
            1 | (1 << 1) | (1 << 63),
            200 * 8,
            1 | (1 << 2),
        ];
        let relr_at = image.put(220, &table);
        image.put(
            240,
            &[DT_RELR, relr_at, DT_RELRSZ, 40, DT_RELRENT, 8, DT_NULL, 0],
        );
        let before = image.words.clone();
        assert_eq!(image.relocate(240), Ok(()));
        let base = image.base() as u64;
        let relocated = [2usize, 3, 5, 65, 66, 128, 200, 202];
        for (i, (&now, &was)) in image.words.iter().zip(&before).enumerate() {
            if relocated.contains(&i) {
                assert_eq!(now, was.wrapping_add(base), "word {i} gains the base");
            } else {
                assert_eq!(now, was, "word {i} is unchanged");
            }
        }
    }

    #[test]
    fn rela_and_relr_together() {
        let mut image = Image::new(128);
        let rela_at = image.put(40, &rela(4 * 8, 0x40));
        let relr_at = image.put(50, &[8 * 8, 1 | (1 << 1)]);
        image.put(
            64,
            &[
                DT_RELR, relr_at, DT_RELRSZ, 16, DT_RELRENT, 8, DT_RELA, rela_at, DT_RELASZ, 24,
                DT_RELAENT, 24, DT_NULL, 0,
            ],
        );
        assert_eq!(image.relocate(64), Ok(()));
        let base = image.base() as u64;
        assert_eq!(image.words[4], base + 0x40);
        assert_eq!(image.words[8], base + 8);
        assert_eq!(image.words[9], base + 9);
        assert_eq!(image.words[10], 10);
    }

    #[test]
    fn other_types_unsupported() {
        // R_X86_64_64 (1), GLOB_DAT (6), JUMP_SLOT (7), TPOFF64 (18), IRELATIVE (37), and
        // NONE (0): a self-contained file has none of them.
        for ty in [0u64, 1, 6, 7, 18, 37, 0xffff_ffff] {
            let mut image = Image::new(64);
            let table = [rela(2 * 8, 0x10), [3 * 8, ty, 0x20], rela(4 * 8, 0x30)].concat();
            let rela_at = image.put(20, &table);
            image.put(
                40,
                &[DT_RELA, rela_at, DT_RELASZ, 72, DT_RELAENT, 24, DT_NULL, 0],
            );
            assert_eq!(
                image.relocate(40),
                Err(RelocError::Unsupported(ty as u32)),
                "type {ty}"
            );
            // The entry itself is never applied.
            assert_eq!(image.words[3], 3);
        }
        // The type is the low half of the entry's second word; a symbol index in the high
        // half does not hide it.
        let mut image = Image::new(64);
        let rela_at = image.put(20, &[2 * 8, (5 << 32) | 1, 0]);
        image.put(
            40,
            &[DT_RELA, rela_at, DT_RELASZ, 24, DT_RELAENT, 24, DT_NULL, 0],
        );
        assert_eq!(image.relocate(40), Err(RelocError::Unsupported(1)));
    }

    /// Phase 7.7 Task 6: a shared object that is its own run-time linker (`libc.so`) has
    /// relocations against symbols beside its relative ones (its first link showed 16
    /// `GLOB_DAT` and 6 `JUMP_SLOT`, with every relative one in the packed table).
    /// [`relocate_relative`] applies the relative ones, wherever they stand among the
    /// others, and leaves the others exactly as they are for the linker's next stage.
    #[test]
    fn relative_only_leaves_the_other_types() {
        for ty in [0u64, 1, 6, 7, 18, 37, (9 << 32) | 6] {
            let mut image = Image::new(64);
            let table = [
                [5 * 8, ty, 0x50],
                rela(2 * 8, 0x10),
                [3 * 8, ty, 0x20],
                rela(4 * 8, 0x30),
            ]
            .concat();
            let rela_at = image.put(20, &table);
            let relr_at = image.put(34, &[8 * 8, (0b101 << 1) | 1]);
            image.put(
                40,
                &[
                    DT_RELA, rela_at, DT_RELASZ, 96, DT_RELAENT, 24, DT_RELR, relr_at, DT_RELRSZ,
                    16, DT_RELRENT, 8, DT_NULL, 0,
                ],
            );
            let base = image.base() as u64;
            let words = image.words.as_mut_ptr();
            // SAFETY: the tables name only words of `image.words`.
            assert_eq!(
                unsafe { relocate_relative(words as usize, words.add(40)) },
                Ok(()),
                "type {ty:#x}"
            );
            assert_eq!(image.words[2], base + 0x10);
            assert_eq!(image.words[4], base + 0x30);
            // The other entries' places are untouched.
            assert_eq!((image.words[3], image.words[5]), (3, 5));
            // The packed table: word 8, then bits 1 and 3 of the bitmap (words 9 and 11).
            assert_eq!(image.words[8], base + 8);
            assert_eq!(image.words[9], base + 9);
            assert_eq!(image.words[10], 10);
            assert_eq!(image.words[11], base + 11);
        }
        // A malformed table is refused as `relocate` refuses it, with nothing written.
        let mut image = Image::new(64);
        let rela_at = image.put(20, &rela(2 * 8, 0x10));
        image.put(
            40,
            &[DT_RELA, rela_at, DT_RELASZ, 25, DT_RELAENT, 24, DT_NULL, 0],
        );
        let words = image.words.as_mut_ptr();
        // SAFETY: as above.
        assert_eq!(
            unsafe { relocate_relative(words as usize, words.add(40)) },
            Err(RelocError::Malformed)
        );
        assert_eq!(image.words[2], 2);
        // SAFETY: a null table is nothing to do.
        assert_eq!(
            unsafe { relocate_relative(0x1000, core::ptr::null()) },
            Ok(())
        );
    }

    #[test]
    fn null_dynamic_does_nothing() {
        // A fixed-address build: the weak `_DYNAMIC` is 0, and so is the base.
        // SAFETY: a null table is never read.
        assert_eq!(unsafe { relocate(0, core::ptr::null()) }, Ok(()));
        assert_eq!(unsafe { relocate(0x40_0000, core::ptr::null()) }, Ok(()));
        // A table with no relocation entries changes nothing either.
        let mut image = Image::new(16);
        image.put(8, &[0x6fff_fffb, 0x0800_0001, DT_NULL, 0]);
        let before = image.words.clone();
        assert_eq!(image.relocate(8), Ok(()));
        assert_eq!(image.words, before);
        // Tables of size 0.
        let mut image = Image::new(32);
        image.put(
            8,
            &[
                DT_RELA, 0, DT_RELASZ, 0, DT_RELAENT, 24, DT_RELR, 0, DT_RELRSZ, 0, DT_RELRENT, 8,
                DT_NULL, 0,
            ],
        );
        let before = image.words.clone();
        assert_eq!(image.relocate(8), Ok(()));
        assert_eq!(image.words, before);
    }

    #[test]
    fn malformed_sizes_refused() {
        let cases: &[(&str, &[u64])] = &[
            (
                "an entry size that is not 24",
                &[DT_RELA, 0, DT_RELASZ, 24, DT_RELAENT, 23, DT_NULL, 0],
            ),
            (
                "an entry size of 0",
                &[DT_RELA, 0, DT_RELASZ, 24, DT_RELAENT, 0, DT_NULL, 0],
            ),
            ("no entry size", &[DT_RELA, 0, DT_RELASZ, 24, DT_NULL, 0]),
            (
                "a size that is no whole number of entries",
                &[DT_RELA, 0, DT_RELASZ, 25, DT_RELAENT, 24, DT_NULL, 0],
            ),
            (
                "a size without a table",
                &[DT_RELASZ, 24, DT_RELAENT, 24, DT_NULL, 0],
            ),
            (
                "a packed entry size that is not 8",
                &[DT_RELR, 0, DT_RELRSZ, 8, DT_RELRENT, 4, DT_NULL, 0],
            ),
            (
                "no packed entry size",
                &[DT_RELR, 0, DT_RELRSZ, 8, DT_NULL, 0],
            ),
            (
                "a packed size that is no whole number of entries",
                &[DT_RELR, 0, DT_RELRSZ, 12, DT_RELRENT, 8, DT_NULL, 0],
            ),
            (
                "a packed size without a table",
                &[DT_RELRSZ, 8, DT_RELRENT, 8, DT_NULL, 0],
            ),
        ];
        for (what, dynamic) in cases {
            let mut image = Image::new(64);
            // Word 0 would be relocated by a table at offset 0 if one were read.
            image.put(32, dynamic);
            let before = image.words.clone();
            assert_eq!(image.relocate(32), Err(RelocError::Malformed), "{what}");
            assert_eq!(image.words, before, "{what}: nothing is written");
        }
        // A packed table that starts with a bitmap has no address to count from.
        let mut image = Image::new(64);
        let relr_at = image.put(20, &[1 | (1 << 1)]);
        image.put(
            32,
            &[DT_RELR, relr_at, DT_RELRSZ, 8, DT_RELRENT, 8, DT_NULL, 0],
        );
        let before = image.words.clone();
        assert_eq!(image.relocate(32), Err(RelocError::Malformed));
        assert_eq!(image.words, before);
    }

    #[test]
    fn a_table_without_an_end_is_refused() {
        // Exactly the most entries, none of them the end: refused without reading past them.
        let mut words = vec![0u64; 2 * DYNAMIC_MAX];
        for pair in words.chunks_mut(2) {
            pair[0] = 0x6fff_fff9;
        }
        // SAFETY: the table is `DYNAMIC_MAX` entries, the most the relocator reads.
        assert_eq!(
            unsafe { relocate(0, words.as_ptr()) },
            Err(RelocError::Malformed)
        );
        // One entry fewer, then the end: fine.
        let last = words.len() - 2;
        words[last] = DT_NULL;
        // SAFETY: as above, and the table ends.
        assert_eq!(unsafe { relocate(0, words.as_ptr()) }, Ok(()));
    }

    /// A pretend file's first page at a page-aligned address, as a loaded program's is: the
    /// ELF header and, after it, the program headers `phdrs` (`(type, address, size in
    /// memory)`), each `phentsize` bytes.
    #[repr(C, align(4096))]
    struct Head([u8; 4096]);

    impl Head {
        fn new(e_type: u16, phentsize: u16, phdrs: &[(u32, u64, u64)]) -> std::boxed::Box<Head> {
            let mut head = std::boxed::Box::new(Head([0; 4096]));
            let b = &mut head.0;
            b[0..4].copy_from_slice(b"\x7fELF");
            (b[4], b[5], b[6]) = (2, 1, 1);
            b[16..18].copy_from_slice(&e_type.to_le_bytes());
            b[18..20].copy_from_slice(&62u16.to_le_bytes());
            b[32..40].copy_from_slice(&64u64.to_le_bytes());
            b[54..56].copy_from_slice(&phentsize.to_le_bytes());
            b[56..58].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
            for (i, &(kind, vaddr, memsz)) in phdrs.iter().enumerate() {
                let at = 64 + usize::from(phentsize) * i;
                b[at..at + 4].copy_from_slice(&kind.to_le_bytes());
                b[at + 16..at + 24].copy_from_slice(&vaddr.to_le_bytes());
                b[at + 40..at + 48].copy_from_slice(&memsz.to_le_bytes());
            }
            head
        }

        /// What [`relro_pages`] reads here, as offsets from the file's first byte (a
        /// position-independent file's addresses count from there).
        fn relro(&self) -> Option<(usize, usize)> {
            let base = self.0.as_ptr();
            // SAFETY: the header and the table it names lie in `self.0`, readable.
            let (start, end) = unsafe { relro_pages(base) }?;
            Some((start - base as usize, end - base as usize))
        }
    }

    const PT_LOAD: u32 = 1;
    const PT_GNU_STACK: u32 = 0x6474_e551;
    const PT_GNU_RELRO: u32 = 0x6474_e552;
    const ET_EXEC: u16 = 2;
    const ET_DYN: u16 = 3;

    #[test]
    fn relro_pages_whole_pages_only() {
        let relro = |vaddr, memsz| {
            Head::new(
                ET_DYN,
                56,
                &[
                    (PT_LOAD, 0, 0x800),
                    (PT_GNU_RELRO, vaddr, memsz),
                    (PT_GNU_STACK, 0, 0),
                ],
            )
            .relro()
        };
        // As Sumi's linker scripts lay a file out: both ends on a page boundary.
        assert_eq!(relro(0x2000, 0x1000), Some((0x2000, 0x3000)));
        assert_eq!(relro(0x2c000, 0x2000), Some((0x2c000, 0x2e000)));
        // An end inside a page rounds down: the data after the run may share that page.
        assert_eq!(relro(0x2000, 0x1288), Some((0x2000, 0x3000)));
        assert_eq!(relro(0x2000, 0x1fff), Some((0x2000, 0x3000)));
        // A start inside a page rounds down too: without a linker script the run starts its
        // segment, whose first page holds nothing else (no two segments share a page).
        assert_eq!(relro(0x2010, 0x1ff0), Some((0x2000, 0x4000)));
        assert_eq!(relro(0x2ff8, 0x8), Some((0x2000, 0x3000)));
        // No whole page: nothing to protect.
        assert_eq!(relro(0x2000, 0x128), None);
        assert_eq!(relro(0x2000, 0xfff), None);
        assert_eq!(relro(0x2010, 0x800), None);
        assert_eq!(relro(0x2000, 0), None);
        // A run that wraps around the address space is none.
        assert_eq!(relro(u64::MAX - 0xfff, 0x2000), None);
        assert_eq!(relro(0x2000, u64::MAX), None);
        // Larger program headers (the size the file gives is the step), and the first such
        // header counts.
        let head = Head::new(
            ET_DYN,
            64,
            &[
                (PT_LOAD, 0, 0x800),
                (PT_GNU_RELRO, 0x5000, 0x3000),
                (PT_GNU_RELRO, 0x9000, 0x1000),
            ],
        );
        assert_eq!(head.relro(), Some((0x5000, 0x8000)));
        // A fixed-address file's addresses are absolute: the base is not added.
        let head = Head::new(ET_EXEC, 56, &[(PT_GNU_RELRO, 0x40_2000, 0x1000)]);
        // SAFETY: the header and its table lie in `head.0`.
        assert_eq!(
            unsafe { relro_pages(head.0.as_ptr()) },
            Some((0x40_2000, 0x40_3000))
        );
    }

    #[test]
    fn relro_pages_none_without_the_header() {
        // A fixed-address program linked without `__ehdr_start`: the weak symbol is 0.
        // SAFETY: a null header is never read.
        assert_eq!(unsafe { relro_pages(core::ptr::null()) }, None);
        // A file without the header, and one with no program headers at all.
        let head = Head::new(ET_DYN, 56, &[(PT_LOAD, 0, 0x800), (PT_GNU_STACK, 0, 0)]);
        assert_eq!(head.relro(), None);
        assert_eq!(Head::new(ET_DYN, 56, &[]).relro(), None);
        // What is there is no ELF header, or names program headers too small to hold the
        // fields: nothing is protected, and nothing is read past the header.
        let mut head = Head::new(ET_DYN, 56, &[(PT_GNU_RELRO, 0x2000, 0x1000)]);
        assert_eq!(head.relro(), Some((0x2000, 0x3000)));
        head.0[0] = 0;
        assert_eq!(head.relro(), None);
        let head = Head::new(ET_DYN, 40, &[(PT_GNU_RELRO, 0x2000, 0x1000)]);
        assert_eq!(head.relro(), None);
        // A header table that would end past the most a file's headers take is not walked.
        let mut head = Head::new(ET_DYN, 56, &[(PT_GNU_RELRO, 0x2000, 0x1000)]);
        head.0[56..58].copy_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(head.relro(), None);
        assert_eq!(EXIT_RELRO, 104);
        assert_eq!(EXIT_RELRO, EXIT_BAD_RELOCATION + 1);
    }
}
