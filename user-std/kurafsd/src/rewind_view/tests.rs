//! The rewind view (6J-7): the list names every retained root but the newest, newest first,
//! eligible or with every reason it is refused, exactly as the engine judges it; a preview
//! says what a rewind drops and changes, warns, and never carries the typed confirmation; a
//! refusal is text; and nothing is written.

use super::*;
use crate::rescue::ReadOnlyDisk;
use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, Mode, ObjKind, Owner, Pool, ROOT_OBJ, VolumeKind};

const NOW: u64 = 1_766_224_800_000_000_000; // 2025-12-20 10:00 UTC
const POOL: [u8; 16] = [0x7c; 16];

fn owner() -> Owner {
    Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    }
}

/// A pool with four roots: the format's, `etc` made (commit A), `etc/motd` written (B), the
/// file grown and provisioning marked at B or not (C, the newest). With `provisioned`, roots
/// before B are refused (Q13).
fn pool(provisioned: bool) -> ReadOnlyDisk<SimDisk> {
    let opts = FormatOptions {
        pool_uuid: POOL,
        device_uuid: [4; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(SimDisk::new(40 << 20), &opts).unwrap();
    let etc = pool
        .create_volume("etc", [5; 16], VolumeKind::File, owner(), NOW)
        .unwrap();
    pool.commit(NOW + 1_000_000_000).unwrap();
    let motd = pool
        .create(etc, ROOT_OBJ, b"motd", ObjKind::File, owner(), NOW)
        .unwrap();
    pool.write(etc, motd, 0, b"one", NOW).unwrap();
    pool.commit(NOW + 2_000_000_000).unwrap();
    if provisioned {
        pool.mark_provisioned().unwrap();
    }
    pool.write(etc, motd, 3, b" two", NOW).unwrap();
    pool.commit(NOW + 3_000_000_000).unwrap();
    ReadOnlyDisk::new(pool.into_disk())
}

#[test]
fn times_ids_and_the_cut() {
    assert_eq!(utc(NOW), "2025-12-20 10:00 UTC");
    assert_eq!(utc(0), "time unknown");
    assert_eq!(uuid(&[0xab; 16]), "ABABABAB-ABAB-ABAB-ABAB-ABABABABABAB");
    let short = "a\nb".to_string();
    assert_eq!(fit(short.clone()), short);
    let long: String = (0..4000).map(|i| format!("line {i}\n")).collect();
    let cut = fit(long.clone());
    assert!(cut.len() <= TEXT_MAX);
    assert!(
        cut.ends_with(&format!("\n{CUT}")),
        "{}",
        &cut[cut.len() - 40..]
    );
    assert!(long.starts_with(&cut[..cut.len() - CUT.len()]));
}

/// Every retained root but the newest is listed, newest first, with the engine's verdict;
/// the text names each with its time, its digest's first bytes and its state or reasons.
#[test]
fn the_list_is_the_engines() {
    for provisioned in [false, true] {
        let mut disk = pool(provisioned);
        let want = rewind_targets(&mut disk.clone()).unwrap();
        let view = answer(&mut disk, RewindAsk { root: None });
        assert_eq!(view.roots.len(), want.targets.len());
        assert!(view.roots.len() >= 2, "{}", view.text);
        for ((r, eligible), t) in view.roots.iter().zip(&want.targets) {
            assert_eq!((r.commit, r.digest), (t.root.commit, t.root.digest));
            assert_eq!(*eligible, t.eligible());
            let line = format!(
                "  commit {} ({}, root {}): ",
                t.root.commit,
                utc(t.time_ns),
                hex(&t.root.digest[..4])
            );
            assert!(view.text.contains(&line), "{line:?} in {}", view.text);
        }
        assert!(view.roots.windows(2).all(|w| w[0].0.commit > w[1].0.commit));
        assert!(view.text.starts_with(&format!(
            "Pool {}, now at commit {} ",
            uuid(&POOL),
            want.head.commit
        )));
        let refused = view.roots.iter().filter(|(_, e)| !e).count();
        if provisioned {
            assert!(refused >= 1, "{}", view.text);
            assert!(
                view.text
                    .contains("not offered: this commit is older than the installation's setup")
            );
        } else {
            assert_eq!(refused, 0, "{}", view.text);
            assert!(view.text.contains(": eligible"));
        }
        assert_eq!(disk.denied(), 0);
    }
}

/// A preview of an eligible root says what changes, ends with the warning, and never carries
/// the typed phrase of the engine's token.
#[test]
fn a_preview_says_what_changes_and_never_the_phrase() {
    let mut disk = pool(false);
    let list = answer(&mut disk, RewindAsk { root: None });
    // The root before the newest: `motd` was "one" there.
    let (root, eligible) = list.roots[0];
    assert!(eligible);
    let engine = preview_rewind(
        &mut disk.clone(),
        &RootId {
            commit: root.commit,
            digest: root.digest,
        },
    )
    .unwrap();
    let view = answer(&mut disk, RewindAsk { root: Some(root) });
    assert!(view.roots.is_empty());
    let text = &view.text;
    for want in [
        "Rewind preview. Nothing is changed.".to_string(),
        format!("Back to commit {} (saved ", root.commit),
        format!("root {}.", hex(&root.digest)),
        "Later states dropped: 1 (commit ".into(),
        "Volumes that change:\n  etc: goes back, 1 file or folder differs".into(),
        "No home folder changes.".into(),
        "Account records do not change.".into(),
        "The trial system does not change.".into(),
    ] {
        assert!(text.contains(&want), "{want:?} in {text}");
    }
    assert!(text.ends_with(REWIND_WARNING));
    assert!(!text.contains(&engine.token.confirmation()), "{text}");
    assert!(!text.contains(&engine.token.identifier()), "{text}");
    assert!(!text.contains("REWIND "));
    assert_eq!(disk.denied(), 0);
}

/// A refused root, a digest that names another root, a commit not kept and a disk with no
/// pool are each answered with text that says why, no roots, and nothing written.
#[test]
fn refusals_are_text() {
    let mut disk = pool(true);
    let list = answer(&mut disk, RewindAsk { root: None });
    let (refused, _) = *list.roots.iter().find(|(_, e)| !e).unwrap();
    let (good, _) = list.roots[0];
    let cases = [
        (
            refused,
            "No preview: the pool cannot be rewound to this commit: this commit is older than the installation's setup",
        ),
        (
            RootRef {
                digest: [9; 32],
                ..good
            },
            "No preview: the pool changed since this was shown",
        ),
        (
            RootRef {
                commit: 999,
                ..good
            },
            "No preview: the pool no longer keeps commit 999",
        ),
    ];
    for (root, want) in cases {
        let view = answer(&mut disk, RewindAsk { root: Some(root) });
        assert!(view.roots.is_empty());
        assert!(view.text.starts_with(want), "{}", view.text);
    }
    let mut blank = ReadOnlyDisk::new(SimDisk::new(1 << 20));
    let view = answer(&mut blank, RewindAsk { root: None });
    assert!(view.roots.is_empty());
    assert!(
        view.text
            .starts_with("The pool's earlier states cannot be listed: "),
        "{}",
        view.text
    );
    assert_eq!(disk.denied() + blank.denied(), 0);
    // The engine's own read-only open of the same disk still works afterwards.
    assert!(Pool::open(disk.clone(), Mode::ReadOnly).is_ok());
}
