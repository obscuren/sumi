//! 6J-1: `lock_run_disk` plus `qemu::run_command` (what the interactive launchers do before a
//! refresh) attach the run disk exactly as found. Whatever state the image is in (clean,
//! torn purge guard, damaged table, a newer revision) or whether it exists at all, taking the
//! lock and choosing the path leaves every byte and every neighbour in the directory alone.
//! Also holds `snapshot` and `damage`, shared with the refresh tests.
use super::tests::seed;
use super::*;
use sumi_kurafs::{BLOCK, Disk, format::Label, format::history::fence_blocks};

/// Everything the run directory holds: names, sizes and the bytes' hash of each file.
pub(super) fn snapshot(dir: &Path) -> BTreeMap<String, (u64, Vec<u8>)> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        // The lock file is the one thing a launch may make.
        if path.extension().is_some_and(|e| e == "lock") {
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        found.insert(name, (bytes.len() as u64, hash(&bytes)));
    }
    found
}

fn hash(bytes: &[u8]) -> Vec<u8> {
    use std::hash::{DefaultHasher, Hasher};
    let mut sum = DefaultHasher::new();
    sum.write(bytes);
    sum.finish().to_le_bytes().to_vec()
}

pub(super) fn damage(name: &str, path: &Path) {
    let mut disk = FileDisk::open(path, true).unwrap();
    let (start, len) = gpt::find(&mut disk, &KURA_POOL_TYPE).unwrap().unwrap();
    match name {
        "clean" => {}
        "purge guard" => {
            let at = start + fence_blocks(len / BLOCK as u64)[0] * BLOCK as u64;
            let mut block = [0; BLOCK];
            disk.read(at, &mut block).unwrap();
            block[32] = 1;
            disk.write(at, &block).unwrap();
        }
        "damaged gpt" => {
            disk.write(0, &[0; SECTOR * 2]).unwrap();
            let last = disk.size() - SECTOR as u64;
            disk.write(last, &[0; SECTOR]).unwrap();
        }
        "unsupported revision" => {
            let mut block = [0; BLOCK];
            disk.read(start, &mut block).unwrap();
            let mut label = Label::decode(&block).unwrap();
            label.version += 1;
            for at in [start, start + len - BLOCK as u64] {
                disk.write(at, &label.encode()).unwrap();
            }
        }
        "missing" => {
            drop(disk);
            fs::remove_file(path).unwrap();
        }
        _ => unreachable!("{name}"),
    }
}

#[test]
fn attaching_the_run_disk_changes_no_byte_in_any_state() {
    for name in [
        "clean",
        "purge guard",
        "damaged gpt",
        "unsupported revision",
        "missing",
    ] {
        let root = std::env::temp_dir().join(format!(
            "xtask-attach-{}-{}",
            name.replace(' ', "-"),
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let path = run_disk_path(&root);
        make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
        damage(name, &path);
        let before = snapshot(path.parent().unwrap());
        assert_eq!(before.contains_key("disk.img"), name != "missing", "{name}");
        let modified = fs::metadata(&path).and_then(|m| m.modified()).ok();
        {
            let (_guard, selected) = lock_run_disk(&path).unwrap();
            assert_eq!(selected.is_some(), name != "missing", "{name}");
            // What the launcher then does: build the command from the selection alone.
            let cmd = crate::qemu::run_command(&root, selected, None).unwrap();
            let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
            assert_eq!(
                args.iter().any(|a| a.contains("disk0")),
                name != "missing",
                "{name}"
            );
        }
        assert_eq!(snapshot(path.parent().unwrap()), before, "{name}");
        assert_eq!(
            fs::metadata(&path).and_then(|m| m.modified()).ok(),
            modified,
            "{name}"
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
