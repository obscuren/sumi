//! The start-up vector `_start` hands musl (Review Focus 1): `argc`, the arguments, a null, the
//! environment, a null, then the auxiliary vector, whose `AT_PHDR` must point at the program
//! headers (musl's `__init_tls` finds `PT_TLS` through it) and which ends in `AT_NULL`.

use std::ffi::CStr;

use sumi_posix::start::{
    AT_NULL, AT_PAGESZ, AT_PHDR, AT_PHENT, AT_PHNUM, AT_RANDOM, AT_SYSINFO_EHDR, Headers, Vector,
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
        let v = Vector::build(&[b"p"], &[], [0; 16], headers);
        let w = v.words();
        let aux = pairs(w, 4);
        assert!(aux.iter().all(|p| p.0 != AT_SYSINFO_EHDR), "{aux:?}");
        assert_eq!(aux.last(), Some(&(AT_NULL, 0)));
    }
}

#[test]
fn no_arguments_and_no_environment() {
    let v = Vector::build(&[], &[], [0; 16], None);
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
    let v = Vector::build(&[b"p"], &[(b"K", b"V")], [7; 16], None);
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
    let first_other = source[start..]
        .find("sumi_rt::bootstrap()")
        .expect("the bootstrap read");
    assert!(protect < first_other);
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
