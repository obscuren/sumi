//! The start-up vector `_start` hands musl (Review Focus 1): `argc`, the arguments, a null, the
//! environment, a null, then the auxiliary vector, whose `AT_PHDR` must point at the program
//! headers (musl's `__init_tls` finds `PT_TLS` through it) and which ends in `AT_NULL`.

use std::ffi::CStr;

use sumi_abi::Handle;
use sumi_posix::fd::{End, Fd, File};
use sumi_posix::start::{
    AT_BASE, AT_EGID, AT_ENTRY, AT_EUID, AT_GID, AT_NULL, AT_PAGESZ, AT_PHDR, AT_PHENT, AT_PHNUM,
    AT_RANDOM, AT_SECURE, AT_SYSINFO_EHDR, AT_UID, Dynamic, Headers, Vector, descriptors,
    read_only_runs, stack_place,
};

/// An ELF header and two program headers (`PT_PHDR`, `PT_TLS`), 8-aligned.
fn image() -> Vec<u64> {
    let mut bytes = [0u8; 64 + 2 * 56];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
    bytes[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
    bytes[56..58].copy_from_slice(&2u16.to_le_bytes()); // e_phnum
    bytes[64..68].copy_from_slice(&6u32.to_le_bytes()); // PT_PHDR
    bytes[120..124].copy_from_slice(&7u32.to_le_bytes()); // PT_TLS
    bytes
        .chunks(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

fn header_bytes(words: &[u64]) -> &[u8] {
    // SAFETY: a `u64` slice is readable as its bytes.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), words.len() * 8) }
}

/// The string a word of the vector points at.
fn string(word: usize) -> String {
    // SAFETY: the vector's string words point at NUL-terminated bytes it owns.
    unsafe { CStr::from_ptr(word as *const std::ffi::c_char) }
        .to_str()
        .unwrap()
        .to_owned()
}

fn pairs(words: &[usize], from: usize) -> Vec<(usize, usize)> {
    words[from..].chunks(2).map(|p| (p[0], p[1])).collect()
}

#[test]
fn auxv_layout() {
    let elf = image();
    let bytes = header_bytes(&elf);
    let headers = Headers::from_elf(bytes, bytes.as_ptr() as usize).unwrap();
    let random = *b"0123456789abcdef";
    let v = Vector::build(
        &[b"chello", b"x"],
        &[(b"HOME", b"/home/test"), (b"A", b"")],
        random,
        Some(headers),
        None,
        false,
    );
    let w = v.words();
    assert_eq!(v.argv(), w.as_ptr());
    assert_eq!(w[0], 2);
    assert_eq!((string(w[1]), string(w[2])), ("chello".into(), "x".into()));
    assert_eq!(w[3], 0);
    assert_eq!(
        (string(w[4]), string(w[5])),
        ("HOME=/home/test".into(), "A=".into())
    );
    assert_eq!(w[6], 0);
    let aux = pairs(w, 7);
    assert_eq!(aux.last(), Some(&(AT_NULL, 0)));
    assert_eq!(aux.iter().filter(|p| p.0 == AT_NULL).count(), 1);
    let get = |t: usize| aux.iter().find(|p| p.0 == t).map(|p| p.1);
    // AT_PHDR is where the program headers are: their types are there.
    let phdr = get(AT_PHDR).unwrap();
    assert_eq!(phdr, bytes.as_ptr() as usize + 64);
    assert_eq!((get(AT_PHENT), get(AT_PHNUM)), (Some(56), Some(2)));
    // SAFETY: `phdr` points into `bytes`, which holds both headers.
    let types: Vec<u32> = (0..2)
        .map(|i| unsafe { ((phdr + i * 56) as *const u32).read_unaligned() })
        .collect();
    assert_eq!(types, [6, 7]);
    assert_eq!(get(AT_PAGESZ), Some(4096));
    let r = get(AT_RANDOM).unwrap();
    // SAFETY: AT_RANDOM points at 16 bytes the vector owns.
    assert_eq!(
        unsafe { std::slice::from_raw_parts(r as *const u8, 16) },
        random
    );
    // Every word that points into the vector's strings stays valid while it lives (moved).
    let moved = v;
    assert_eq!(string(moved.words()[1]), "chello");
}

/// Task 1's review (M5): musl keeps `VDSO_USEFUL`, so an `AT_SYSINFO_EHDR` (33) would send it
/// looking for a vDSO Sumi has not got. `_start` never gives one.
#[test]
fn auxv_has_no_sysinfo_ehdr() {
    let elf = image();
    let bytes = header_bytes(&elf);
    for headers in [Headers::from_elf(bytes, bytes.as_ptr() as usize), None] {
        let v = Vector::build(&[b"p"], &[], [0; 16], headers, None, false);
        let w = v.words();
        let aux = pairs(w, 4);
        assert!(aux.iter().all(|p| p.0 != AT_SYSINFO_EHDR), "{aux:?}");
        assert_eq!(aux.last(), Some(&(AT_NULL, 0)));
    }
}

#[test]
fn no_arguments_and_no_environment() {
    let v = Vector::build(&[], &[], [0; 16], None, None, false);
    let w = v.words();
    assert_eq!(&w[..3], [0, 0, 0]);
    let aux = pairs(w, 3);
    assert!(aux.iter().all(|p| p.0 != AT_PHDR));
    assert_eq!(aux.last(), Some(&(AT_NULL, 0)));
}

#[test]
fn headers_need_an_elf_header() {
    let elf = image();
    let bytes = header_bytes(&elf);
    assert!(Headers::from_elf(&bytes[..40], 0).is_none());
    let mut bad = bytes.to_vec();
    bad[0] = 0;
    assert!(Headers::from_elf(&bad, 0).is_none());
}

/// Phase 7.5b Task 4 (ruling 75-L15 gone): a C program runs on the kernel's main stack (8 MiB,
/// filled in on touch: invariant M10), so the start file maps no stack of its own and
/// switches to none, and the vector `_start` builds is musl's to read wherever it lies.
/// A check of the file's text: `_start` runs only on Sumi, where no host test can reach it.
#[test]
fn no_own_stack() {
    let source = include_str!("../src/start.rs");
    for gone in [
        "C_STACK_SIZE",
        "C_STACK_BASE",
        "vmo_create",
        "vmo_map",
        "fn switch",
    ] {
        assert!(!source.contains(gone), "start.rs still has {gone}");
    }
    // The vector is the same wherever it is built: the words stay valid for the vector's life.
    let v = Vector::build(&[b"p"], &[(b"K", b"V")], [7; 16], None, None, false);
    assert_eq!(string(v.words()[1]), "p");
}

/// Invariant P6: `_start` relocates the program before anything else runs, through the C-ABI
/// wrapper, and only then calls `start`.
#[test]
fn start_relocates_first() {
    let source = include_str!("../src/start.rs");
    let relocate = source.find("call {relocate}").expect("relocate call");
    let start = source.find("call {start}").expect("start call");
    assert!(relocate < start);
    assert!(source.contains("unsafe extern \"C\" fn relocate_or_exit"));
}

/// Invariant M6 (phase 7.7 Task 2): the first thing `start` does, once the program is
/// relocated, is take write away from its RELRO run; nothing of the program (reading the
/// bootstrap message, musl's start, `main`) runs before that. A check of the file's text, as
/// above: the run itself is checked on Sumi (the kernel test `relro_write_is_killed` for
/// `sumi-rt`'s start, which this one calls, and Task 7's boot for a C program).
#[test]
fn start_protects_relro_first() {
    let source = include_str!("../src/start.rs");
    let start = source
        .find("extern \"C\" fn start() -> ! {")
        .expect("start");
    let protect = source[start..]
        .find("sumi_rt::protect_relro_or_exit(")
        .expect("the protect call");
    // Everything else `start` does is `begin`'s (phase 7.7 Task 6: the work a static and a
    // dynamic start share), which reads the bootstrap message first.
    let first_other = source[start..].find("begin(").expect("the call of begin");
    assert!(protect < first_other);
    let begin = source.find("pub(crate) fn begin(").expect("begin");
    assert!(source[begin..].contains("sumi_rt::bootstrap()"));
    // `libc.so`'s start protects nothing itself: musl's linker still relocates.
    assert!(!include_str!("../src/dlstart.rs").contains("protect_relro_or_exit("));
    // Statements of `start` before the call: none (comments only).
    let before = &source[start..start + protect];
    let code: Vec<&str> = before
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//"))
        .collect();
    assert_eq!(code, ["unsafe {"], "{before}");
}

/// Invariant P10 (phase 7.7 Task 7): both starts tell `mprotect` which pages the kernel
/// loaded without write, so it refuses write there: a static program's start for its own
/// file and its RELRO run, `libc.so`'s start for the program's file and its own. A check of
/// the files' text, as above (they are built for Sumi only); the fude-libs boot's
/// `cgreet text` is the check on Sumi.
#[test]
fn both_starts_note_what_was_loaded_read_only() {
    let source = include_str!("../src/start.rs");
    let start = source
        .find("extern \"C\" fn start() -> ! {")
        .expect("start");
    let body = &source[start..];
    let image = body
        .find("super::note_image(posix, own)")
        .expect("the program's own file");
    let relro = body.find("relro_pages(own)").expect("its RELRO run");
    let noted = body[relro..]
        .find("posix.note_lowered(start as u64, (end - start) as u64)")
        .expect("the run noted");
    assert!(image < relro + noted);
    let dynamic = include_str!("../src/dlstart.rs");
    for file in ["ehdr as *const u8", "base as *const u8"] {
        let call = format!("crate::start::entry::note_image(posix, {file});");
        assert_eq!(dynamic.matches(call.as_str()).count(), 1, "{call}");
    }
}

/// The auxiliary pairs of `v`, which has `strings` argument and environment strings.
fn aux_of(v: &Vector, strings: usize) -> Vec<(usize, usize)> {
    pairs(v.words(), 3 + strings)
}

/// Phase 7.7 Task 6: the vector `libc.so`'s start (`_dlstart`) builds for musl's run-time
/// linker describes the **program**, not `libc.so`: `AT_PHDR` is the program's header table
/// (from the header the kernel passed in `rsi`), `AT_BASE` is where `libc.so` itself is,
/// `AT_ENTRY` the program's entry, and both identity pairs are there and equal, so musl's
/// `(aux[0] & 0x7800) == 0x7800` holds and it trusts the environment unless `AT_SECURE` says
/// otherwise.
#[test]
fn dynamic_vector_describes_the_program() {
    let elf = image();
    let bytes = header_bytes(&elf);
    let ehdr = bytes.as_ptr() as usize;
    let dynamic = Dynamic::of_program(bytes, ehdr, 0x4000_1000, ehdr + 0x1234, 1002, 100).unwrap();
    assert_eq!(
        (dynamic.phdr, dynamic.phent, dynamic.phnum),
        (ehdr + 64, 56, 2)
    );
    let v = Vector::build(
        &[b"chello", b"one"],
        &[(b"A", b"b")],
        [3; 16],
        None,
        Some(dynamic),
        false,
    );
    let aux = aux_of(&v, 3);
    let get = |t: usize| {
        let found: Vec<usize> = aux.iter().filter(|p| p.0 == t).map(|p| p.1).collect();
        assert!(found.len() <= 1, "tag {t} twice: {aux:?}");
        found.first().copied()
    };
    assert_eq!(get(AT_PHDR), Some(ehdr + 64));
    assert_eq!((get(AT_PHENT), get(AT_PHNUM)), (Some(56), Some(2)));
    assert_eq!(get(AT_BASE), Some(0x4000_1000));
    assert_eq!(get(AT_ENTRY), Some(ehdr + 0x1234));
    assert_eq!(get(AT_PAGESZ), Some(4096));
    assert!(get(AT_RANDOM).is_some());
    assert_eq!((get(AT_UID), get(AT_EUID)), (Some(1002), Some(1002)));
    assert_eq!((get(AT_GID), get(AT_EGID)), (Some(100), Some(100)));
    assert_eq!(get(AT_SECURE), Some(0));
    assert_eq!(aux.last(), Some(&(AT_NULL, 0)));
    assert!(aux.iter().all(|p| p.0 != AT_SYSINFO_EHDR), "{aux:?}");
    // musl's own test of the four identity entries (`__dls3`, `__init_libc`): each tag below
    // 64 sets its bit in `aux[0]`.
    let seen = aux
        .iter()
        .filter(|p| p.0 < 64)
        .fold(0u64, |bits, p| bits | 1 << p.0);
    assert_eq!(seen & 0x7800, 0x7800);
    assert_eq!((AT_UID, AT_EUID, AT_GID, AT_EGID), (11, 12, 13, 14));
    assert_eq!((AT_BASE, AT_ENTRY, AT_SECURE), (7, 9, 23));
    // A header that is no ELF header describes nothing: `libc.so` was run as a command.
    assert!(Dynamic::of_program(&bytes[..40], ehdr, 0, 0, 0, 0).is_none());
    let mut bad = bytes.to_vec();
    bad[1] = b'X';
    assert!(Dynamic::of_program(&bad, ehdr, 0, 0, 0, 0).is_none());
}

/// A static program's vector is what it was before phase 7.7 (ruling 75b-T4-m1: it stays on
/// the heap, and musl's static start needs no more): the three header entries, the page
/// size, the random bytes, the end. No base, no entry, no identity, no `AT_SECURE`.
#[test]
fn static_vector_is_unchanged() {
    let elf = image();
    let bytes = header_bytes(&elf);
    let headers = Headers::from_elf(bytes, bytes.as_ptr() as usize);
    let v = Vector::build(
        &[b"chello-static", b"one"],
        &[(b"A", b"b")],
        [3; 16],
        headers,
        None,
        false,
    );
    let tags: Vec<usize> = aux_of(&v, 3).iter().map(|p| p.0).collect();
    assert_eq!(
        tags,
        [AT_PHDR, AT_PHENT, AT_PHNUM, AT_PAGESZ, AT_RANDOM, AT_NULL]
    );
    let v = Vector::build(&[b"p"], &[], [3; 16], None, None, false);
    let tags: Vec<usize> = aux_of(&v, 1).iter().map(|p| p.0).collect();
    assert_eq!(tags, [AT_PAGESZ, AT_RANDOM, AT_NULL]);
}

/// Phase 7.7 Task 8 (pre-flight A11, invariant A8): a marked static start adds `AT_SECURE =
/// 1` to its vector and nothing else (musl's static start then sets `libc.secure` and checks
/// descriptors 0–2); an unmarked one is unchanged (`static_vector_is_unchanged`). A marked
/// dynamic vector has the same entries as an unmarked one, with `AT_SECURE` 1 instead of 0,
/// so its length, which `_dlstart` copies to the stack, does not depend on the mark.
#[test]
fn secure_static_start_sets_at_secure() {
    let elf = image();
    let bytes = header_bytes(&elf);
    let headers = Headers::from_elf(bytes, bytes.as_ptr() as usize);
    let build = |secure| {
        Vector::build(
            &[b"chello-static", b"one"],
            &[(b"A", b"b")],
            [3; 16],
            headers,
            None,
            secure,
        )
    };
    let (plain, marked) = (build(false), build(true));
    let tags = |v: &Vector| -> Vec<usize> { aux_of(v, 3).iter().map(|p| p.0).collect() };
    assert_eq!(
        tags(&marked),
        [
            AT_PHDR, AT_PHENT, AT_PHNUM, AT_PAGESZ, AT_RANDOM, AT_SECURE, AT_NULL
        ]
    );
    let secure: Vec<usize> = aux_of(&marked, 3)
        .iter()
        .filter(|p| p.0 == AT_SECURE)
        .map(|p| p.1)
        .collect();
    assert_eq!(secure, [1]);
    // Nothing else changed: without that pair the two vectors' tags are the same.
    let rest: Vec<usize> = tags(&marked)
        .into_iter()
        .filter(|&t| t != AT_SECURE)
        .collect();
    assert_eq!(rest, tags(&plain));
    assert!(!tags(&plain).contains(&AT_SECURE));
    // No headers at all (a file that is no ELF image): still only the one pair more.
    let v = Vector::build(&[b"p"], &[], [3; 16], None, None, true);
    let tags: Vec<usize> = aux_of(&v, 1).iter().map(|p| p.0).collect();
    assert_eq!(tags, [AT_PAGESZ, AT_RANDOM, AT_SECURE, AT_NULL]);
    // A dynamic vector: the same tags marked or not, the value 1 or 0.
    let dynamic = Dynamic::of_program(bytes, bytes.as_ptr() as usize, 1, 2, 3, 4).unwrap();
    let of = |secure| Vector::build(&[b"p"], &[], [3; 16], None, Some(dynamic), secure);
    let (plain, marked) = (of(false), of(true));
    let (plain, marked) = (aux_of(&plain, 1), aux_of(&marked, 1));
    assert_eq!(plain.len(), 13);
    assert_eq!(marked.len(), 13);
    for (a, b) in plain.iter().zip(&marked) {
        assert_eq!(a.0, b.0);
        match a.0 {
            AT_SECURE => assert_eq!((a.1, b.1), (0, 1)),
            AT_RANDOM => {}
            _ => assert_eq!(a.1, b.1, "tag {}", a.0),
        }
    }
    // The start reads the mark from the start-up message's flags, tells the process's Linux
    // state, and builds the vector from what that says, in both starts (they share `begin`).
    let source = include_str!("../src/start.rs");
    let begin = &source[source.find("pub(crate) fn begin(").unwrap()..];
    let order = [
        "let image = boot.take(\"sys\");",
        "Sumi::new(ns, image, tty, ctl)",
        "posix.mark(startup.flags, image.is_some());",
        "let secure = posix.secure();",
        "secure,\n        );",
    ];
    let mut at = 0;
    for step in order {
        let found = begin[at..]
            .find(step)
            .unwrap_or_else(|| panic!("`{step}` after byte {at}"));
        at += found + step.len();
    }
}

/// Pre-flight A2: `_dlstart`'s assembly puts the vector's words on the main stack, at
/// `stack_place(top, count)`, and musl's linker ends with a jump to the program with the
/// stack pointer there: the words must lie wholly below the stack's top, and `argc` on a
/// 16-byte boundary, for an odd and an even count alike.
#[test]
fn vector_words_fit_and_align() {
    // 4096 arguments and 4096 variables: one word each, `argc`, two nulls, 13 pairs.
    let args: Vec<Vec<u8>> = (0..4096).map(|i| format!("a{i}").into_bytes()).collect();
    let keys: Vec<Vec<u8>> = (0..4096).map(|i| format!("K{i}").into_bytes()).collect();
    let arg_refs: Vec<&[u8]> = args.iter().map(Vec::as_slice).collect();
    let env: Vec<(&[u8], &[u8])> = keys.iter().map(|k| (k.as_slice(), &b"v"[..])).collect();
    let elf = image();
    let bytes = header_bytes(&elf);
    let dynamic = Dynamic::of_program(bytes, bytes.as_ptr() as usize, 1, 2, 3, 4).unwrap();
    let v = Vector::build(&arg_refs, &env, [0; 16], None, Some(dynamic), false);
    assert_eq!(v.words().len(), 1 + 4096 + 1 + 4096 + 1 + 2 * 13);
    assert_eq!(v.words()[0], 4096);
    assert_eq!(string(v.words()[4096]), "a4095");
    assert_eq!(string(v.words()[4098 + 4095]), "K4095=v");

    // The main stack's top is page aligned (Task 5's contract); any 16-byte-aligned top
    // works the same.
    for top in [0x7f00_0000_1000usize, 0x7fff_ffff_f000, 0x7f12_3456_7890] {
        for count in [1usize, 2, 3, 20, 21, 8220, 8221] {
            let at = stack_place(top, count);
            assert_eq!(at % 16, 0, "top {top:#x} count {count}");
            assert!(at + count * 8 <= top, "top {top:#x} count {count}");
            // No more than one word of padding: nothing is wasted, and nothing overlaps.
            assert!(top - (at + count * 8) < 16, "top {top:#x} count {count}");
        }
    }
    // The assembly does exactly that, in this order, and only then enters musl's linker:
    // no Rust frame is live when the words are copied.
    let source = include_str!("../src/dlstart.rs");
    let order = [
        "call {relocate}",
        "call {start}",
        "shl rdx, 3",
        "sub rsp, rdx",
        "and rsp, -16",
        "rep movsq",
        "call {dls2}",
    ];
    let mut from = 0;
    for step in order {
        let at = source[from..]
            .find(step)
            .unwrap_or_else(|| panic!("dlstart.rs: `{step}` missing or out of order"));
        from += at + step.len();
    }
}

/// An ELF header of type `kind` and a table of the program headers `(type, flags, vaddr,
/// memsz)`.
fn loaded(kind: u16, phdrs: &[(u32, u32, u64, u64)]) -> Vec<u8> {
    let mut bytes = vec![0u8; 64 + phdrs.len() * 56];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[16..18].copy_from_slice(&kind.to_le_bytes()); // e_type
    bytes[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
    bytes[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
    bytes[56..58].copy_from_slice(&(phdrs.len() as u16).to_le_bytes()); // e_phnum
    for (i, &(kind, flags, vaddr, memsz)) in phdrs.iter().enumerate() {
        let h = &mut bytes[64 + i * 56..][..56];
        h[..4].copy_from_slice(&kind.to_le_bytes());
        h[4..8].copy_from_slice(&flags.to_le_bytes());
        h[16..24].copy_from_slice(&vaddr.to_le_bytes());
        h[40..48].copy_from_slice(&memsz.to_le_bytes());
    }
    bytes
}

/// Phase 7.7 Task 7 (invariant P10): the pages of a loaded file that were mapped without
/// write are its `PT_LOAD` segments without `PF_W`, in whole pages, at the load base: the
/// start tells `mprotect` of them, which then refuses write there.
#[test]
fn read_only_runs_are_the_segments_without_write() {
    let (pt_load, pt_tls, pt_gnu_relro) = (1u32, 7u32, 0x6474_e552u32);
    let (r, rx, rw) = (4u32, 5u32, 6u32);
    let base = 0x0000_0400_0000_0000u64;
    // The layout the linker gives a program: headers and constants, code, the RELRO part
    // of the data, the data.
    let phdrs = [
        (6, r, 0x40, 0x230),
        (pt_load, r, 0, 0x1234),
        (pt_load, rx, 0x2240, 0x3001),
        (pt_load, rw, 0x6250, 0xdb0),
        (pt_load, rw, 0x8000, 0x4000),
        (pt_tls, r, 0x6250, 0x10),
        (pt_gnu_relro, r, 0x6250, 0xdb0),
    ];
    // Position-independent (`ET_DYN`): from the base. Only the two loads without write;
    // the writable ones, the RELRO header and the others are not listed.
    assert_eq!(
        read_only_runs(&loaded(3, &phdrs), base),
        [(base, base + 0x2000), (base + 0x2000, base + 0x6000)]
    );
    // A fixed-address file (`ET_EXEC`): its addresses as they are.
    assert_eq!(
        read_only_runs(&loaded(2, &phdrs), base),
        [(0, 0x2000), (0x2000, 0x6000)]
    );
    // An empty segment, one that wraps, a table that passes the bytes given, no ELF
    // header: nothing, and no panic.
    let odd = [
        (pt_load, r, 0x1000, 0),
        (pt_load, r, u64::MAX - 0x10, 0x100),
        (pt_load, rx, 0x3000, 1),
    ];
    assert_eq!(
        read_only_runs(&loaded(3, &odd), base),
        [(base + 0x3000, base + 0x4000)]
    );
    let mut short = loaded(3, &phdrs);
    short.truncate(64 + 2 * 56 + 10);
    assert_eq!(read_only_runs(&short, base), [(base, base + 0x2000)]);
    let mut huge = loaded(3, &phdrs);
    huge[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(read_only_runs(&huge, base), []);
    assert_eq!(read_only_runs(&[0u8; 200], base), []);
    assert_eq!(read_only_runs(&[], base), []);
}

/// Phase 7.6 spec §5.5.4: the start takes every `fd:N` and `fd:N:file` its starter gave, not
/// only 0 to 2, so a C program sees `3>file` as fd 3. 0 is read and 1 and 2 written, as
/// before; from 3 up a stream is read or written as its handle allows (`fd:3` here reads: Fude
/// passes a read file's pump that way), and a file connection is read and written as its
/// server allows. Each handle is taken once; nothing else is.
#[test]
fn takes_every_fd_n() {
    let mut given: std::collections::BTreeMap<String, u64> = [
        ("fd:0", 10),
        ("fd:1:file", 11),
        ("fd:2", 12),
        ("fd:3", 13),
        ("fd:4:file", 14),
        ("fd:7", 17),
        ("fd:1023", 33),
        ("tty", 20),
    ]
    .into_iter()
    .map(|(n, h)| (n.to_string(), h))
    .collect();
    let table = descriptors(|name| given.remove(name).map(Handle), |h| h == Handle(13));
    assert_eq!(
        table,
        [
            (0, Fd::Stream(Handle(10), End::Reader)),
            (1, Fd::File(File::new(Handle(11), false, true, false))),
            (2, Fd::Stream(Handle(12), End::Writer)),
            (3, Fd::Stream(Handle(13), End::Reader)),
            (4, Fd::File(File::new(Handle(14), true, true, false))),
            (7, Fd::Stream(Handle(17), End::Writer)),
            (1023, Fd::Stream(Handle(33), End::Writer)),
        ]
    );
    // Every descriptor's handle taken, nothing else.
    assert_eq!(given.into_keys().collect::<Vec<_>>(), ["tty"]);
}
