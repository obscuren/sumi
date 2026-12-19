//! Trusted installation media (KuraFS stage 6, increment 6M-1; owner rulings Q14-Q16 of
//! 2026-12-19): the manifest of a build's sealed system content, made from the very file list
//! [`crate::kura::sync_sys`] writes into the volume `sys` ([`crate::image::Image::sys`]), and
//! the pin the build's boot module is to carry ([`sumi_install::PIN_PATH`]).
//!
//! Nothing here writes a disk or an image yet: putting the pin into the boot module (a made
//! file of the ramdisk, after `sys` is final) and writing media are later increments.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "6M-1 builds the pure pieces; 6M-1b puts the pin into the boot module"
    )
)]

use sumi_install::{Arch, Entry, Identity, Manifest};

use crate::guest::Guest;
use crate::image::SysFile;

/// The manifest architecture of `guest`.
pub(crate) fn arch_of(guest: Guest) -> Arch {
    match guest {
        Guest::X86 => Arch::X86_64,
        Guest::Arm => Arch::Aarch64,
    }
}

/// The manifest of the `sys` files `files` of a `guest` build labelled `label`: one entry per
/// file, its path, mode, size and content digest, exactly as `sync_sys` would write the file
/// (a file with two names is two entries of equal digests). Refuses what the manifest refuses
/// (a path listed twice, a file that holds files, a mode beyond permissions, a path or label
/// outside the manifest's rules), each named.
pub(crate) fn manifest_of(
    files: &[SysFile],
    guest: Guest,
    label: &str,
) -> Result<Manifest, String> {
    let entries: Vec<Entry> = files
        .iter()
        .map(|f| Entry::of(&f.path, f.mode, &f.data))
        .collect();
    let identity = Identity {
        arch: arch_of(guest),
        label: label.into(),
    };
    Manifest::new(identity, entries.clone()).map_err(|e| {
        // The error's index is in path order: name the entry.
        let mut sorted: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        sorted.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        let at = |i: usize| sorted.get(i).copied().unwrap_or("?");
        use sumi_install::ManifestError as E;
        match e {
            E::BadPath(i) => format!("installation manifest: {:?} is not a manifest path", at(i)),
            E::BadMode(i) => format!("installation manifest: {} has mode beyond 0777", at(i)),
            E::Duplicate(i) => format!("installation manifest: {} is listed twice", at(i)),
            E::FileHoldsFiles(i) => {
                format!(
                    "installation manifest: {} is listed as a file and holds files",
                    at(i)
                )
            }
            E::BadLabel => format!("installation manifest: bad build label {label:?}"),
            other => format!("installation manifest: {other:?}"),
        }
    })
}

/// The pin file of `manifest` as a ramdisk's made file: `(path, bytes)`.
pub(crate) fn pin_file(manifest: &Manifest) -> (String, Vec<u8>) {
    (
        sumi_install::PIN_PATH.into(),
        manifest.pin().encode().into_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use sumi_install::{Pin, verify_entry, verify_manifest};

    fn file(path: &str, mode: u16, data: &[u8]) -> SysFile {
        SysFile {
            path: path.into(),
            mode,
            data: data.to_vec(),
        }
    }

    /// The manifest describes every file of the list, in path order, and each file's bytes
    /// verify against its entry.
    #[test]
    fn manifest_describes_the_sys_files() {
        let files = [
            file("etc/image", 0o644, b"sumi system image 1\n"),
            file("bin/tcc", 0o755, b"tcc"),
            file("bin/cc", 0o755, b"tcc"),
            file("share/doom/doom1.wad", 0o644, b"IWAD"),
        ];
        let m = manifest_of(&files, Guest::Arm, "sumi test").unwrap();
        assert_eq!(m.identity().arch, Arch::Aarch64);
        assert_eq!(m.identity().label, "sumi test");
        let paths: Vec<&str> = m.entries().iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            ["bin/cc", "bin/tcc", "etc/image", "share/doom/doom1.wad"]
        );
        for f in &files {
            let e = m.entry(&f.path).unwrap();
            assert_eq!(
                (e.mode, e.size),
                (f.mode, f.data.len() as u64),
                "{}",
                f.path
            );
            assert_eq!(verify_entry(e, &f.data), Ok(()), "{}", f.path);
        }
        assert_eq!(
            m.entry("bin/cc").unwrap().digest,
            m.entry("bin/tcc").unwrap().digest
        );
        // The order of the list does not matter.
        let mut reversed = files.to_vec();
        reversed.reverse();
        let again = manifest_of(&reversed, Guest::Arm, "sumi test").unwrap();
        assert_eq!(again.encode(), m.encode());
    }

    /// The pin file holds the manifest's pin; the manifest verifies against it and a manifest
    /// of other bytes or another architecture does not.
    #[test]
    fn the_pin_verifies_its_own_build_only() {
        let files = [file("etc/image", 0o644, b"sumi system image 1\n")];
        let x86 = manifest_of(&files, Guest::X86, "sumi test").unwrap();
        let (path, bytes) = pin_file(&x86);
        assert_eq!(path, "etc/install.pin");
        let pin = Pin::decode(&bytes).unwrap();
        assert_eq!(pin, x86.pin());
        assert_eq!(verify_manifest(&x86.encode(), &pin), Ok(x86.clone()));
        let changed = [file("etc/image", 0o644, b"sumi system image 2\n")];
        let changed = manifest_of(&changed, Guest::X86, "sumi test").unwrap();
        assert!(verify_manifest(&changed.encode(), &pin).is_err());
        let arm = manifest_of(&files, Guest::Arm, "sumi test").unwrap();
        assert!(verify_manifest(&arm.encode(), &pin).is_err());
        assert_eq!(arch_of(Guest::X86), Arch::X86_64);
    }

    /// The lists `sync_sys` refuses, the manifest refuses too, naming the path.
    #[test]
    fn refuses_what_sync_refuses() {
        let twice = [file("bin/a", 0o755, b"1"), file("bin/a", 0o755, b"2")];
        let e = manifest_of(&twice, Guest::X86, "l").unwrap_err();
        assert!(e.contains("bin/a is listed twice"), "{e}");
        let holds = [file("bin", 0o644, b""), file("bin/a", 0o755, b"")];
        let e = manifest_of(&holds, Guest::X86, "l").unwrap_err();
        assert!(e.contains("bin is listed as a file and holds files"), "{e}");
        let setuid = [file("bin/su", 0o4755, b"")];
        let e = manifest_of(&setuid, Guest::X86, "l").unwrap_err();
        assert!(e.contains("bin/su has mode beyond 0777"), "{e}");
        let bad = [file("bin/../x", 0o755, b"")];
        let e = manifest_of(&bad, Guest::X86, "l").unwrap_err();
        assert!(e.contains("\"bin/../x\" is not a manifest path"), "{e}");
        let e = manifest_of(&[file("a", 0o644, b"")], Guest::X86, "").unwrap_err();
        assert!(e.contains("bad build label"), "{e}");
        let e = manifest_of(&[], Guest::X86, "l").unwrap_err();
        assert!(e.contains("Empty"), "{e}");
    }

    /// The list the image build makes ([`crate::image::sys_files`]: `etc/image`, programs,
    /// made files, the C library under two names and the compiler under two) has a manifest
    /// that describes each of its files.
    #[test]
    fn the_image_builds_sys_has_a_manifest() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/xtask-tests/install");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("init"), crate::pie::testing::static_pie()).unwrap();
        fs::write(dir.join("svc"), b"service").unwrap();
        fs::write(dir.join("libc.so"), b"the library").unwrap();
        fs::write(dir.join("stdio.h"), b"h").unwrap();
        fs::write(dir.join("tcc"), crate::pie::testing::static_pie()).unwrap();
        let library = crate::image::testing_library(
            dir.join("libc.so"),
            vec![("include/stdio.h".into(), dir.join("stdio.h"))],
            dir.join("tcc"),
        );
        let programs = [
            ("bin/init", dir.join("init")),
            ("services/accountd", dir.join("svc")),
        ];
        let made = [("share/fude/completions/ls".to_string(), b"-a".to_vec())];
        let files = crate::image::sys_files(&programs, &made, Some(&library)).unwrap();
        let m = manifest_of(&files, Guest::X86, "sumi test").unwrap();
        assert_eq!(m.entries().len(), files.len());
        for f in &files {
            let e = m.entry(&f.path).unwrap();
            assert_eq!(e.mode, f.mode, "{}", f.path);
            assert_eq!(verify_entry(e, &f.data), Ok(()), "{}", f.path);
        }
        for alias in ["lib/ld-musl-x86_64.so.1", "bin/cc"] {
            assert!(m.entry(alias).is_some(), "{alias}");
        }
    }
}
