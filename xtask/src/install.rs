//! Trusted installation media (KuraFS stage 6, increment 6M-1; owner rulings Q14-Q16 of
//! 2026-12-19): the manifest of a build's sealed system content, made from the very file list
//! [`crate::kura::sync_sys`] writes into the volume `sys` ([`crate::image::Image::sys`]), and
//! the pin the build's boot module carries ([`sumi_install::PIN_PATH`]).
//!
//! The boot module pins the final `sys` ([`crate::image::install_manifest`]).
//! Stage 7E builds a separate raw Kura disk from those same files. No host
//! run disk, account seed, ESP or application volume supplies payload bytes.

use std::fs::File;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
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

/// Only a freshly generated disk may be attached as installation media.
/// Keep construction private so an existing export or run disk cannot
/// accidentally be passed to the QEMU attachment helper.
pub(super) struct Media(PathBuf);

impl Media {
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

/// Write one complete K-R1 medium in a newly reserved private boot folder.
/// Refuse a stale system list, foreign target or account content before
/// creating a file. The guest verifies the medium again against its own pin.
pub(super) fn write_media(
    dir: &Path,
    guest: Guest,
    which: crate::image::Ramdisk,
    initrd: &[u8],
    files: &[SysFile],
) -> Result<Media, String> {
    let pin = sumi_initrd::Archive::new(initrd)
        .find(sumi_install::PIN_PATH)
        .ok_or("installation requires a pinned boot module")?;
    let manifest = crate::image::verified_manifest(files, guest, which, pin)?;
    if !files.contains(&crate::image::system_manifest(guest)) {
        return Err("installation requires this build's etc/system".into());
    }
    for file in files {
        crate::image::check_shared_file("the installation payload", &file.path, &file.data)?;
    }

    let path = dir.join("install.img");
    if path.to_str().is_none_or(|s| s.contains([',', ':'])) {
        return Err(format!("invalid QEMU image path {}", path.display()));
    }
    // Never truncate or reopen a path for writing. The fresh handle is
    // the only writer even if creation fails halfway through the build.
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    crate::kura::write_install(file, manifest, files)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    println!(
        "xtask: installation media for {} at {}",
        guest.name(),
        path.display()
    );
    Ok(Media(path))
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

    fn pinned(files: &[SysFile], guest: Guest) -> Vec<u8> {
        let manifest =
            crate::image::install_manifest(files, guest, crate::image::Ramdisk::Graphical).unwrap();
        let mut archive = sumi_initrd::Writer::new();
        let (path, data) = pin_file(&manifest);
        archive.add_file(&path, &data).unwrap();
        archive.finish()
    }

    /// The comparison ID is ephemeral, exclusive to the existing primary,
    /// and never added to an ordinary or media-only boot.
    #[test]
    fn only_a_selected_installation_target_gets_a_launch_id() {
        let media = Media(PathBuf::from("install.img"));
        let target = Path::new("disk.img");
        for guest in [Guest::X86, Guest::Arm] {
            let launch = |target, media| {
                let mut cmd = std::process::Command::new("qemu");
                crate::qemu::attach_run_disks(&mut cmd, guest, target, media).unwrap();
                cmd.get_args()
                    .map(|s| s.to_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            };
            for args in [launch(Some(target), None), launch(None, Some(&media))] {
                assert!(args.iter().all(|arg| !arg.contains("serial=")));
            }
            let id = || {
                let args = launch(Some(target), Some(&media));
                assert_eq!(args.iter().filter(|a| a.contains("serial=")).count(), 1);
                let device = args.iter().find(|a| a.contains("drive=disk0,")).unwrap();
                let (_, serial) = device.split_once(",serial=").unwrap();
                let n = u64::from_str_radix(serial, 16).unwrap();
                assert_ne!(n, 0);
                assert_eq!(serial, format!("{n:016X}"));
                assert!(
                    args.iter()
                        .any(|a| a.contains("id=disk1,format=raw,readonly=on,"))
                );
                n
            };
            assert_ne!(id(), id());
        }
    }

    /// Check the medium from a new read-only open. In particular, writing a
    /// bootable GPT disk or copying the seed would be different from K-R1.
    #[test]
    fn exact_build_on_read_only_secondary_disk() {
        use crate::image::{Ramdisk, system_manifest};
        use crate::kura::FileDisk;
        use std::os::unix::fs::PermissionsExt;
        use sumi_kurafs::{Mode, Pool, ROOT_OBJ, TrialState, VolumeKind};

        let root = tempfile::tempdir().unwrap();
        for guest in [Guest::X86, Guest::Arm] {
            let mut files = vec![
                system_manifest(guest),
                file("bin/demo", 0o755, b"example"),
                file("include/demo/empty", 0o644, b""),
            ];
            // A desktop build has about 390 files totalling 18 MiB. The
            // earlier single-commit writer refused such a build on both
            // guests despite ample physical space. Include large aliases
            // and many small files so both reservation costs are exercised.
            if guest == Guest::X86 {
                let program = vec![0x5a; 4 << 20];
                files.push(file("bin/tcc", 0o755, &program));
                files.push(file("bin/cc", 0o755, &program));
                for i in 0..384 {
                    files.push(file(
                        &format!("share/syntax/{}/{i}.ini", i % 20),
                        0o644,
                        &vec![i as u8; 27 << 10],
                    ));
                }
            }
            let dir = crate::kura_boot::media_dir(root.path(), guest).unwrap();
            let initrd = pinned(&files, guest);
            let image = write_media(&dir, guest, Ramdisk::Graphical, &initrd, &files).unwrap();
            let path = image.path();
            assert_eq!(path, dir.join("install.img"));
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
            let mut cmd = std::process::Command::new("qemu");
            crate::qemu::attach_install_disk(&mut cmd, &image);
            let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
            assert_eq!(
                args[1],
                format!(
                    "if=none,id=disk1,format=raw,readonly=on,file={}",
                    path.display()
                )
            );
            assert_eq!(
                args[3],
                "virtio-blk-pci,drive=disk1,disable-legacy=on,addr=0x8"
            );

            let mut pool =
                Pool::open(FileDisk::open(path, false).unwrap(), Mode::ReadOnly).unwrap();
            assert!(pool.check().unwrap().is_clean());
            // The final commit alone publishes the manifest. Look through
            // every retained root, including the last payload-only commit.
            let mut prior = false;
            for root in pool.kept_roots() {
                if root.commit == pool.last_commit() {
                    continue;
                }
                let reader = FileDisk::open(path, false).unwrap();
                let mut old = Pool::open_at(reader, root.commit, Mode::ReadOnly).unwrap();
                if let Some(vol) = old.volume("install").unwrap() {
                    prior = true;
                    assert!(old.lookup(vol, ROOT_OBJ, b"manifest").unwrap().is_none());
                }
            }
            assert!(prior);
            let rec = pool.install_record().unwrap();
            assert!(!rec.fresh && rec.provisioned.is_none() && rec.default_system.is_none());
            assert_eq!(rec.trial, TrialState::None);
            let volumes = pool.volumes().unwrap();
            assert_eq!(volumes.len(), 1);
            let vol = &volumes[0];
            assert_eq!(vol.name, "install");
            assert_eq!(vol.kind, VolumeKind::File);
            let root = pool.read_dir(vol.id, ROOT_OBJ, 0, 3).unwrap();
            assert_eq!(root.entries.len(), 2);
            let mut read = |path: &str, mode| {
                let mut obj = ROOT_OBJ;
                for leaf in path.split('/') {
                    obj = pool.lookup(vol.id, obj, leaf.as_bytes()).unwrap().unwrap();
                }
                let st = pool.stat(vol.id, obj).unwrap();
                assert_eq!((st.uid, st.gid, st.mode), (0, 0, mode));
                let mut data = vec![0; st.size as usize];
                assert_eq!(pool.read(vol.id, obj, 0, &mut data).unwrap(), data.len());
                data
            };
            let pin = Pin::decode(
                sumi_initrd::Archive::new(&initrd)
                    .find("etc/install.pin")
                    .unwrap(),
            )
            .unwrap();
            let manifest = verify_manifest(&read("manifest", 0o644), &pin).unwrap();
            assert_eq!(manifest.entries().len(), files.len());
            for src in files {
                let data = read(&format!("sys/{}", src.path), u32::from(src.mode));
                assert_eq!(data, src.data);
                verify_entry(manifest.entry(&src.path).unwrap(), &data).unwrap();
            }
        }
    }

    #[test]
    fn install_media_requires_a_current_pin_schema_and_credential_free_payload() {
        use crate::image::{Ramdisk, system_manifest};
        let root = tempfile::tempdir().unwrap();
        let guest = Guest::X86;
        let files = [system_manifest(guest), file("bin/a", 0o755, b"first")];
        let initrd = pinned(&files, guest);
        let refused = |module: &[u8], files: &[SysFile]| {
            assert!(write_media(root.path(), guest, Ramdisk::Graphical, module, files).is_err());
            assert!(root.path().read_dir().unwrap().next().is_none());
        };
        refused(&[], &files);
        refused(&pinned(&files, Guest::Arm), &files);
        refused(
            &initrd,
            &[system_manifest(guest), file("bin/a", 0o755, b"other")],
        );
        for files in [
            vec![system_manifest(Guest::Arm)],
            vec![file("etc/system", 0o644, b"future")],
            vec![file("bin/a", 0o755, b"missing manifest")],
            vec![system_manifest(guest), file("etc/passwd", 0o644, b"test")],
            vec![
                system_manifest(guest),
                file("service/accountd/group", 0o600, b"test"),
            ],
            vec![
                system_manifest(guest),
                file("share/test", 0o644, b"$argon2id$m=1,t=1,p=1$abc$def"),
            ],
        ] {
            refused(&pinned(&files, guest), &files);
        }
    }

    #[test]
    fn install_media_never_replaces_an_existing_image_or_follows_its_link() {
        let root = tempfile::tempdir().unwrap();
        let guest = Guest::Arm;
        let files = [crate::image::system_manifest(guest)];
        let initrd = pinned(&files, guest);
        let image = root.path().join("install.img");
        let target = root.path().join("disk.img");
        fs::write(&image, b"old media").unwrap();
        let write = || {
            write_media(
                root.path(),
                guest,
                crate::image::Ramdisk::Graphical,
                &initrd,
                &files,
            )
        };
        assert!(write().is_err());
        assert_eq!(fs::read(&image).unwrap(), b"old media");
        fs::rename(&image, &target).unwrap();
        std::os::unix::fs::symlink(&target, &image).unwrap();
        assert!(write().is_err());
        assert!(image.is_symlink());
        assert_eq!(fs::read(&target).unwrap(), b"old media");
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
