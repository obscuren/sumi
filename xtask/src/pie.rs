//! The build's check of a position-independent program's layout (pre-flight A5; invariants
//! M9, P6): every program Sumi builds is a static-pie the kernel's loader accepts and the
//! program's own start code can relocate.
//!
//! The linker scripts (`user/sumi-rt/user.ld` and its two siblings) name every section and
//! put them in one order, so that no two segments share a page and everything the relocator
//! writes lies in a writable segment. A section the script does not name is placed by the
//! linker's own rule, wherever that is; a compiler update that adds one could land it in the
//! wrong segment unseen. So the build looks at what the linker made, not at the script.

/// A program header: the fields the check reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Phdr {
    kind: u32,
    flags: u32,
    vaddr: u64,
    memsz: u64,
}

const ET_DYN: u16 = 3;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_GNU_STACK: u32 = 0x6474_e551;
const PT_GNU_RELRO: u32 = 0x6474_e552;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PAGE: u64 = 4096;

/// The file's type (`e_type`) and its program headers; an error if `elf` is no 64-bit
/// little-endian x86_64 ELF file or its header table lies outside it.
fn headers(elf: &[u8]) -> Result<(u16, Vec<Phdr>), String> {
    // `N` bytes at `at`, wherever a hostile header points.
    fn bytes<const N: usize>(elf: &[u8], at: usize) -> Option<[u8; N]> {
        elf.get(at..)?.get(..N)?.try_into().ok()
    }
    let u16_at = |at: usize| bytes(elf, at).map(u16::from_le_bytes);
    let u32_at = |at: usize| bytes(elf, at).map(u32::from_le_bytes);
    let u64_at = |at: usize| bytes(elf, at).map(u64::from_le_bytes);
    let short = || "is cut short".to_string();
    if elf.get(..4) != Some(b"\x7fELF") || elf.get(4..6) != Some(&[2, 1]) {
        return Err("is no 64-bit little-endian ELF file".into());
    }
    if u16_at(18) != Some(62) {
        return Err("is not built for x86_64".into());
    }
    let e_type = u16_at(16).ok_or_else(short)?;
    let phoff = usize::try_from(u64_at(32).ok_or_else(short)?).map_err(|_| short())?;
    let phentsize = usize::from(u16_at(54).ok_or_else(short)?);
    let phnum = usize::from(u16_at(56).ok_or_else(short)?);
    if phentsize < 56 {
        return Err(format!("has program headers of {phentsize} bytes"));
    }
    let mut phdrs = Vec::with_capacity(phnum);
    for i in 0..phnum {
        // Past the file's end for any offset that would overflow: cut short.
        let at = phoff.saturating_add(i * phentsize).min(usize::MAX - 64);
        phdrs.push(Phdr {
            kind: u32_at(at).ok_or_else(short)?,
            flags: u32_at(at + 4).ok_or_else(short)?,
            vaddr: u64_at(at + 16).ok_or_else(short)?,
            memsz: u64_at(at + 40).ok_or_else(short)?,
        });
    }
    Ok((e_type, phdrs))
}

/// Checks that `elf` is a position-independent program laid out as Sumi's loader and
/// relocator need; the error says what is wrong (the caller names the file):
///
/// - it is `ET_DYN` with no interpreter (`PT_INTERP`): a static-pie;
/// - no two `PT_LOAD` segments share a page (the loader's own rule, `sumi_elf`'s
///   `SegmentsOverlap`), and none is writable and executable;
/// - it has a dynamic section (`PT_DYNAMIC`), which lies inside a writable `PT_LOAD`, and so
///   does the run the linker marks read-only after relocation (`PT_GNU_RELRO`), if it has
///   one: the relocator writes there, and the kernel does not enforce RELRO yet;
/// - it has a `PT_GNU_STACK` header (where a file's own main-stack size goes).
pub fn check_layout(elf: &[u8]) -> Result<(), String> {
    let (e_type, phdrs) = headers(elf)?;
    if e_type != ET_DYN {
        return Err(format!(
            "is not position-independent (e_type {e_type}, not ET_DYN)"
        ));
    }
    if phdrs.iter().any(|p| p.kind == PT_INTERP) {
        return Err("names an interpreter (PT_INTERP): it is not a static-pie".into());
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
    let in_writable_load = |p: &Phdr| -> Result<bool, String> {
        let p_end = end(p)?;
        for l in &loads {
            if l.flags & PF_W != 0 && l.vaddr <= p.vaddr && p_end <= end(l)? {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let mut dynamic = false;
    for p in &phdrs {
        let name = match p.kind {
            PT_DYNAMIC => {
                dynamic = true;
                "its dynamic section (PT_DYNAMIC)"
            }
            PT_GNU_RELRO => "its RELRO run (PT_GNU_RELRO)",
            _ => continue,
        };
        if !in_writable_load(p)? {
            return Err(format!(
                "has {name}, at {:#x}, outside every writable segment: the relocator could not \
                 write there",
                p.vaddr
            ));
        }
    }
    if !dynamic {
        return Err("has no dynamic section (PT_DYNAMIC)".into());
    }
    if !phdrs.iter().any(|p| p.kind == PT_GNU_STACK) {
        return Err("has no PT_GNU_STACK header".into());
    }
    Ok(())
}

/// Checks every program of a ramdisk (`programs`: `(ramdisk path, built file)`, as
/// `image::ramdisk` takes them) that lies in `bin/` ([`check_layout`]): each is a static-pie.
/// Plan 7.5b Task 4 (invariant M9, `every_image_program_is_pie`), the last of the three
/// toolchains' own checks: `exit_zero`, the one fixed-address test program, is embedded in
/// the ktest kernel and in no ramdisk, so no image holds an `ET_EXEC` file. A file that cannot
/// be read fails the check; a file outside `bin/` (a WAD, a configuration file) is not looked at.
pub fn every_image_program_is_pie(programs: &[(&str, std::path::PathBuf)]) -> Result<(), String> {
    for (path, src) in programs.iter().filter(|(path, _)| path.starts_with("bin/")) {
        let elf = std::fs::read(src)
            .map_err(|e| format!("{path}: cannot read {}: {e}", src.display()))?;
        check_layout(&elf).map_err(|e| format!("{path} {e}"))?;
    }
    Ok(())
}

/// Whether `elf` is a fixed-address file (`ET_EXEC`): the one test program built that way.
pub fn is_fixed_address(elf: &[u8]) -> Result<bool, String> {
    Ok(headers(elf)?.0 == 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: u32 = 4;
    const W: u32 = 2;
    const X: u32 = 1;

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

    fn check(phdrs: &[(u32, u32, u64, u64)]) -> Result<(), String> {
        check_layout(&build(3, phdrs))
    }

    #[test]
    fn the_scripts_layout_passes() {
        assert_eq!(check(&good()), Ok(()));
        // Without a RELRO run, and with a stack size of its own.
        let mut phdrs = good();
        phdrs.remove(5);
        phdrs[5].3 = 16 << 10;
        assert_eq!(check(&phdrs), Ok(()));
    }

    #[test]
    fn a_fixed_address_file_is_refused() {
        let err = check_layout(&build(2, &good())).unwrap_err();
        assert!(err.contains("not position-independent"), "{err}");
        assert_eq!(is_fixed_address(&build(2, &good())), Ok(true));
        assert_eq!(is_fixed_address(&build(3, &good())), Ok(false));
    }

    #[test]
    fn an_interpreter_is_refused() {
        let mut phdrs = good();
        phdrs.push((PT_INTERP, R, 0x200, 0x1c));
        assert!(check(&phdrs).unwrap_err().contains("PT_INTERP"));
    }

    #[test]
    fn segments_sharing_a_page_are_refused() {
        // Text first, as the old script had it: the headers' segment and the text share
        // page 0.
        let mut phdrs = good();
        phdrs[2] = (PT_LOAD, R | X, 0x800, 0x700);
        assert!(check(&phdrs).unwrap_err().contains("share a page"));
        // Touching pages do not share one.
        let mut phdrs = good();
        phdrs[1] = (PT_LOAD, R, 0, 0x1000);
        assert_eq!(check(&phdrs), Ok(()));
        phdrs[1] = (PT_LOAD, R, 0, 0x1001);
        assert!(check(&phdrs).unwrap_err().contains("share a page"));
    }

    #[test]
    fn writable_and_executable_is_refused() {
        let mut phdrs = good();
        phdrs[2].1 = R | W | X;
        assert!(
            check(&phdrs)
                .unwrap_err()
                .contains("writable and executable")
        );
    }

    #[test]
    fn relocated_sections_must_be_writable() {
        // The dynamic section in the read-only segment.
        let mut phdrs = good();
        phdrs[4] = (PT_DYNAMIC, R | W, 0x100, 0xb0);
        assert!(check(&phdrs).unwrap_err().contains("PT_DYNAMIC"));
        // Reaching past the writable segment's end.
        let mut phdrs = good();
        phdrs[4] = (PT_DYNAMIC, R | W, 0x5700, 0x200);
        assert!(check(&phdrs).unwrap_err().contains("PT_DYNAMIC"));
        // The RELRO run in the text.
        let mut phdrs = good();
        phdrs[5] = (PT_GNU_RELRO, R, 0x1000, 0x1000);
        assert!(check(&phdrs).unwrap_err().contains("PT_GNU_RELRO"));
        // No dynamic section at all: nothing to relocate by.
        let mut phdrs = good();
        phdrs.remove(4);
        assert!(check(&phdrs).unwrap_err().contains("no dynamic section"));
    }

    #[test]
    fn a_stack_header_is_required() {
        let mut phdrs = good();
        phdrs.pop();
        assert!(check(&phdrs).unwrap_err().contains("PT_GNU_STACK"));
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

    /// Pre-flight A5, plan 7.5b Task 4: every program a ramdisk holds in `bin/` is a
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
        std::fs::remove_dir_all(scratch()).unwrap();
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
        assert!(check(&phdrs).is_err());
    }
}
