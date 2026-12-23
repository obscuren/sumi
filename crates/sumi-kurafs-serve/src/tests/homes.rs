//! Homes and service storage as volumes: `sumi-ramfs`'s home tests carried (a home is the
//! volume `home/NAME` now), a home made again over a removed one, the homes at start, and the
//! storage volumes of services.

use std::string::String;
use std::vec::Vec;

use sumi_kurafs::{ObjKind, Owner, ROOT_OBJ, VolumeKind};
use sumi_proto::{BAD_MESSAGE, BAD_PATH, EXISTS, NOT_EMPTY, NOT_FOUND, kind};
use sumi_ramfs::{CREATE_MODE, HOME_MODE, SKEL_DIR_MODE, Who};

use super::*;
use crate::homes::{WALK_PAGES, skel_dirs, skeleton};
use crate::tree::PAGE_ENTRIES;
use crate::{Node, SkelEntry};

#[test]
fn entropy_refusal_or_collision_never_creates_a_volume() {
    type Source = fn() -> Result<[u8; 16], sumi_proto::Status>;
    let sources: [Source; 3] = [|| Err(sumi_proto::IO), || Ok([0; 16]), || Ok([1; 16])];
    for random in sources {
        let mut fs = crate::Fs::new(pool(), POOL_UUID, random);
        assert_eq!(
            fs.make_home("new", 1010, 1010, &[], false, NOW),
            Err(sumi_proto::IO)
        );
        assert_eq!(fs.open_storage("new", NOW), Err(sumi_proto::IO));
        assert!(fs.pool_mut().volume("home/new").unwrap().is_none());
        assert!(fs.pool_mut().volume("service/new").unwrap().is_none());
    }
}

const INIT: &[u8] = b"# Fude's start file\nalias ll='ls -l'\n";

/// The skeleton the home tests use: a start file two directories down, and an empty
/// directory named by an entry of its own.
fn skel() -> Vec<SkelEntry> {
    [(".config/fude/init", false, INIT), ("docs", true, &b""[..])]
        .into_iter()
        .map(|(path, dir, data)| SkelEntry {
            path: String::from(path),
            dir,
            data: data.to_vec(),
        })
        .collect()
}

fn bob() -> Who {
    Who::new(1003, 1003, &[1003])
}

/// The kind of the volume `name`, if there is one.
fn kind_of(fs: &mut Fs<SimDisk>, name: &str) -> Option<VolumeKind> {
    let vols = fs.pool_mut().volumes().unwrap();
    vols.into_iter().find(|v| v.name == name).map(|v| v.kind)
}

/// Phase 7.6 (spec §5.2), on Kura: a new home is the volume `home/NAME`, a `File` volume whose
/// root is the new uid's, mode 0700, with the skeleton in it, every node the new owner's.
#[test]
fn make_home_makes_a_volume() {
    let World { mut fs, home, .. } = world();
    let skel = skel();
    fs.make_home("bob", 1003, 1003, &skel, false, NOW).unwrap();
    assert_eq!(kind_of(&mut fs, "home/bob"), Some(VolumeKind::File));
    let root = fs.volume_root("home/bob").unwrap();
    assert_eq!(fs.lookup(home, "bob", &bob()), Ok(root));
    let st = fs.stat(root).unwrap();
    assert_eq!(
        (st.uid, st.gid, st.mode, st.kind),
        (1003, 1003, HOME_MODE, kind::DIR)
    );
    let init = fs.lookup(root, ".config/fude/init", &bob()).unwrap();
    assert_eq!(read_all(&mut fs, init), INIT);
    let st = fs.stat(init).unwrap();
    assert_eq!((st.uid, st.gid, st.mode), (1003, 1003, CREATE_MODE));
    for dir in [".config", ".config/fude", "docs"] {
        let node = fs.lookup(root, dir, &bob()).unwrap();
        let st = fs.stat(node).unwrap();
        assert_eq!(
            (st.uid, st.gid, st.mode, st.kind),
            (1003, 1003, SKEL_DIR_MODE, kind::DIR),
            "{dir}"
        );
    }
    let docs = fs.lookup(root, "docs", &bob()).unwrap();
    assert_eq!(fs.read_dir(docs, &bob(), 0, 8192), Ok((Vec::new(), 0)));
    // A skeleton that cannot be made (a name Kura cannot hold) leaves no home behind.
    let mut bad = skel.clone();
    bad.push(SkelEntry {
        path: String::from("docs/.versions"),
        dir: false,
        data: Vec::new(),
    });
    assert_eq!(
        fs.make_home("carol", 1004, 1004, &bad, false, NOW),
        Err(BAD_PATH)
    );
    assert_eq!(kind_of(&mut fs, "home/carol"), None);
    assert_eq!(fs.owns_any(1004), Ok(false));
    // A name that is no path component is refused before anything is asked.
    for name in ["", "a/b", "..", "."] {
        assert_eq!(
            fs.make_home(name, 1004, 1004, &skel, true, NOW),
            Err(BAD_PATH),
            "{name:?}"
        );
    }
}

/// Phase 7.6 (ruling 76-C8 I6): `MAKE_HOME` refuses a uid that owns any object in a `File`
/// volume (a file left in `/etc` by an earlier holder of the uid), so it is never handed to a
/// new user; `again` (privd's rollback) makes it anyway. `Service` and `Sealed` volumes are
/// not asked.
#[test]
fn make_home_refuses_a_uid_that_owns_nodes() {
    let World { mut fs, home, .. } = world();
    let skel = skel();
    let etc = fs.pool_mut().volume("etc").unwrap().unwrap();
    let left = Owner {
        uid: 1003,
        gid: 1003,
        mode: 0o644,
    };
    fs.pool_mut()
        .create(etc, ROOT_OBJ, b"left", ObjKind::File, left, NOW)
        .unwrap();
    assert_eq!(fs.owns_any(1003), Ok(true));
    assert_eq!(fs.owns_any(1004), Ok(false));
    // Objects in a service's storage and in a sealed volume do not count.
    let Node::In { vol: storage, .. } = fs.open_storage("accountd", NOW).unwrap() else {
        panic!("storage is a volume");
    };
    let sys = fs.pool_mut().volume("sys").unwrap().unwrap();
    for (vol, uid) in [(storage, 1005), (sys, 1006)] {
        let o = Owner {
            uid,
            gid: uid,
            mode: 0o644,
        };
        fs.pool_mut()
            .create(vol, ROOT_OBJ, b"x", ObjKind::File, o, NOW)
            .unwrap();
        assert_eq!(fs.owns_any(uid), Ok(false), "{uid}");
    }
    let before = fs.pool_mut().volumes().unwrap();
    assert_eq!(
        fs.make_home("bob", 1003, 1003, &skel, false, NOW),
        Err(EXISTS)
    );
    assert_eq!(fs.pool_mut().volumes().unwrap(), before, "nothing made");
    assert_eq!(fs.lookup(home, "bob", &root()), Err(NOT_FOUND));
    fs.make_home("bob", 1003, 1003, &skel, true, NOW).unwrap();
    let bob_root = fs.volume_root("home/bob").unwrap();
    assert_eq!(fs.lookup(home, "bob", &root()), Ok(bob_root));
    // A name that is there is `EXISTS`, `again` or not.
    for again in [false, true] {
        assert_eq!(
            fs.make_home("test", 1007, 1007, &skel, again, NOW),
            Err(EXISTS)
        );
    }
    // A fresh uid needs no `again`.
    fs.make_home("carol", 1004, 1004, &skel, false, NOW)
        .unwrap();
}

/// Phase 7.6 (spec §5.2, rulings 76-C2, 76-C8 I5): `REMOVE_HOME` removes only a home its uid
/// owns, only one that holds the skeleton alone without `recursive`, and the whole volume with
/// it; a refusal changes nothing.
#[test]
fn remove_home_needs_the_owner() {
    let World { mut fs, home, .. } = world();
    let skel = skel();
    fs.make_home("bob", 1003, 1003, &skel, false, NOW).unwrap();
    let before = fs.pool_mut().volumes().unwrap();
    assert_eq!(
        fs.remove_home("nobody", 1003, true, &skel, NOW),
        Err(NOT_FOUND)
    );
    for uid in [0, 1000, 1004] {
        assert_eq!(
            fs.remove_home("bob", uid, true, &skel, NOW),
            Err(DENIED),
            "uid {uid}"
        );
    }
    assert_eq!(fs.pool_mut().volumes().unwrap(), before);
    // A file the user wrote: plain removal refuses, nothing changes.
    let me = bob();
    let root_bob = fs.lookup(home, "bob", &me).unwrap();
    fs.mkdir(root_bob, "src", 0o755, &me, NOW).unwrap();
    let main = b"int main(void) { return 0; }\n";
    put(&mut fs, root_bob, "src/main.c", &me, main).unwrap();
    assert_eq!(
        fs.remove_home("bob", 1003, false, &skel, NOW),
        Err(NOT_EMPTY)
    );
    assert_eq!(fs.pool_mut().volumes().unwrap(), before);
    let src = fs.lookup(root_bob, "src/main.c", &me).unwrap();
    assert_eq!(read_all(&mut fs, src), main);
    // With `recursive`: the volume goes.
    fs.remove_home("bob", 1003, true, &skel, NOW).unwrap();
    assert_eq!(kind_of(&mut fs, "home/bob"), None);
    assert_eq!(fs.lookup(home, "bob", &root()), Err(NOT_FOUND));
    assert_eq!(fs.owns_any(1003), Ok(false));
    // A skeleton-only home goes without `recursive`, also with part of the skeleton gone.
    fs.make_home("carol", 1004, 1004, &skel, false, NOW)
        .unwrap();
    let carol = Who::new(1004, 1004, &[1004]);
    let root_carol = fs.lookup(home, "carol", &carol).unwrap();
    fs.unlink(root_carol, "docs", &carol, NOW).unwrap();
    fs.remove_home("carol", 1004, false, &skel, NOW).unwrap();
    assert_eq!(fs.owns_any(1004), Ok(false));
}

/// Phase 7.6 (ruling 76-C8 I5): a home that holds only the skeleton, byte for byte, counts as
/// empty for `REMOVE_HOME`; one byte changed, or one more file or directory, does not.
#[test]
fn remove_home_keeps_a_home_that_is_more_than_the_skeleton() {
    let World { mut fs, home, .. } = world();
    let skel = skel();
    fs.make_home("bob", 1003, 1003, &skel, false, NOW).unwrap();
    let me = bob();
    let root_bob = fs.lookup(home, "bob", &me).unwrap();
    let init = fs.lookup(root_bob, ".config/fude/init", &me).unwrap();
    // One byte changed; longer by a byte.
    fs.write(init, 3, b"X", NOW).unwrap();
    assert_eq!(
        fs.remove_home("bob", 1003, false, &skel, NOW),
        Err(NOT_EMPTY)
    );
    fs.write(init, 3, &INIT[3..4], NOW).unwrap();
    fs.write(init, INIT.len() as u64, b"\n", NOW).unwrap();
    assert_eq!(
        fs.remove_home("bob", 1003, false, &skel, NOW),
        Err(NOT_EMPTY)
    );
    fs.set_size(init, INIT.len() as u64, NOW).unwrap();
    // One extra empty file, at the top, beside the start file or in the skeleton's empty
    // directory; one extra directory.
    for extra in ["notes", ".config/fude/history", "docs/todo"] {
        put(&mut fs, root_bob, extra, &me, b"").unwrap();
        assert_eq!(
            fs.remove_home("bob", 1003, false, &skel, NOW),
            Err(NOT_EMPTY),
            "{extra}"
        );
        fs.unlink(root_bob, extra, &me, NOW).unwrap();
    }
    fs.mkdir(root_bob, ".local", 0o755, &me, NOW).unwrap();
    assert_eq!(
        fs.remove_home("bob", 1003, false, &skel, NOW),
        Err(NOT_EMPTY)
    );
    fs.unlink(root_bob, ".local", &me, NOW).unwrap();
    // As made again: it goes.
    fs.remove_home("bob", 1003, false, &skel, NOW).unwrap();
    // With no skeleton, only an empty home is.
    fs.make_home("dan", 1005, 1005, &[], false, NOW).unwrap();
    assert_eq!(fs.remove_home("dan", 1005, false, &skel, NOW), Ok(()));
    fs.make_home("eve", 1006, 1006, &skel, false, NOW).unwrap();
    assert_eq!(fs.remove_home("eve", 1006, false, &[], NOW), Err(NOT_EMPTY));
}

/// What `kurafsd` gives a new home: its start files and `skel_dirs`.
fn whole_skel() -> Vec<SkelEntry> {
    let mut all = skel();
    all.extend(skel_dirs());
    all
}

/// What `kurafsd` puts in a new home. A start file that cannot be read is left out.
#[test]
fn the_skeleton_holds_the_folders_and_the_files_that_are_there() {
    let read = |rel: &str| (rel == ".config/fude/init").then(|| b"hi".to_vec());
    let all = skeleton(&[".config/fude/init", "gone"], read);
    let file = SkelEntry {
        path: ".config/fude/init".into(),
        dir: false,
        data: b"hi".to_vec(),
    };
    let mut expected = skel_dirs();
    assert!(!expected.is_empty());
    expected.push(file);
    assert_eq!(all, expected);
}

/// `cp -r Edit.app ~/applications` needs the folder. Without it, `cp` would make the bundle
/// itself `~/applications`.
#[test]
fn a_new_home_has_an_applications_folder() {
    let World { mut fs, home, .. } = world();
    let skel = whole_skel();
    fs.make_home("bob", 1003, 1003, &skel, false, NOW).unwrap();
    // The homes made at start have it too.
    let passwd = "alice:1001:1001:Alice:/home/alice:/bin/fude\n";
    assert_eq!(fs.homes_from(passwd, &skel, NOW), Ok((1, 1)));
    for (name, uid) in [("bob", 1003), ("alice", 1001)] {
        let who = Who::new(uid, uid, &[uid]);
        let at = fs.lookup(home, name, &who).unwrap();
        let apps = fs.lookup(at, "applications", &who).unwrap();
        let st = fs.stat(apps).unwrap();
        assert_eq!(
            (st.uid, st.gid, st.mode, st.kind),
            (uid, uid, 0o755, kind::DIR),
            "{name}"
        );
        assert_eq!(fs.read_dir(apps, &who, 0, 8192), Ok((Vec::new(), 0)));
        fs.mkdir(apps, "Edit.app", 0o755, &who, NOW).unwrap();
    }
}

/// A plain `userdel` still removes a home that nobody used: a new one, and one made before new
/// homes got the folder. An app in the folder is the user's, and keeps the home.
#[test]
fn an_untouched_home_with_the_folder_counts_as_skeleton_only() {
    let World { mut fs, home, .. } = world();
    let skel = whole_skel();
    for made_with in [&skel, &self::skel()] {
        fs.make_home("bob", 1003, 1003, made_with, false, NOW)
            .unwrap();
        assert_eq!(fs.remove_home("bob", 1003, false, &skel, NOW), Ok(()));
    }
    fs.make_home("bob", 1003, 1003, &skel, false, NOW).unwrap();
    let me = bob();
    let root_bob = fs.lookup(home, "bob", &me).unwrap();
    let refused = |fs: &mut Fs<SimDisk>, what: &str| {
        let r = fs.remove_home("bob", 1003, false, &skel, NOW);
        assert_eq!(r, Err(NOT_EMPTY), "{what}");
    };
    // Even an empty folder or file in it.
    fs.mkdir(root_bob, "applications/Edit.app", 0o755, &me, NOW)
        .unwrap();
    refused(&mut fs, "an app");
    fs.unlink(root_bob, "applications/Edit.app", &me, NOW)
        .unwrap();
    put(&mut fs, root_bob, "applications/note", &me, b"").unwrap();
    refused(&mut fs, "a file in the folder");
    fs.unlink(root_bob, "applications/note", &me, NOW).unwrap();
    // A file with the folder's name.
    fs.unlink(root_bob, "applications", &me, NOW).unwrap();
    put(&mut fs, root_bob, "applications", &me, b"").unwrap();
    refused(&mut fs, "a file for the folder");
    fs.unlink(root_bob, "applications", &me, NOW).unwrap();
    assert_eq!(fs.remove_home("bob", 1003, false, &skel, NOW), Ok(()));
}

/// Review Focus 5: a home removed and made again for a new uid holds only the skeleton, never
/// a file of the earlier holder, also after a commit and a reopen.
#[test]
fn a_home_made_again_holds_only_the_skeleton() {
    let World { mut fs, home, .. } = world();
    let skel = skel();
    fs.make_home("bob", 1003, 1003, &skel, false, NOW).unwrap();
    let old = fs.lookup(home, "bob", &bob()).unwrap();
    put(&mut fs, old, "secret", &bob(), b"the old bob's").unwrap();
    fs.remove_home("bob", 1003, true, &skel, NOW).unwrap();
    fs.make_home("bob", 1004, 1004, &skel, false, NOW).unwrap();
    let new_bob = Who::new(1004, 1004, &[1004]);
    let check = |fs: &mut Fs<SimDisk>| {
        let at = fs.lookup(Node::Homes, "bob", &new_bob).unwrap();
        assert_ne!(at, old, "a new volume");
        assert_eq!(fs.stat(at).unwrap().uid, 1004);
        assert_eq!(fs.lookup(at, "secret", &new_bob), Err(NOT_FOUND));
        let (names, _) = fs.read_dir(at, &new_bob, 0, 8192).unwrap();
        let mut names: Vec<String> = names.into_iter().map(|(n, _)| n).collect();
        names.sort();
        assert_eq!(names, [".config", "docs"]);
        assert_eq!(fs.owns_any(1003), Ok(false));
        assert_eq!(fs.remove_home("bob", 1003, true, &skel, NOW), Err(DENIED));
    };
    check(&mut fs);
    let mut fs = reopen(fs);
    check(&mut fs);
    // Still only the skeleton: a plain removal takes it.
    fs.remove_home("bob", 1004, false, &skel, NOW).unwrap();
}

/// Homes at start: every missing home of root and of each uid >= 1000 in `passwd` is made
/// (`again`), none for a system account; one that is there is counted, not made.
#[test]
fn homes_from_makes_the_missing() {
    let World { mut fs, home, .. } = world();
    let skel = skel();
    let passwd = "root:0:0:root:/home/root:/bin/fude\n\
                  logd:5:5:logs:/var/log:/bin/fude\n\
                  test:1000:1000:Test:/home/test:/bin/fude\n\
                  alice:1001:1001:Alice:/home/alice:/bin/fude\n";
    // root owns the system volumes' roots: only `again` makes its home.
    assert_eq!(fs.homes_from(passwd, &skel, NOW), Ok((3, 2)));
    for (name, uid) in [("root", 0), ("alice", 1001)] {
        let at = fs.lookup(home, name, &root()).unwrap();
        let st = fs.stat(at).unwrap();
        assert_eq!((st.uid, st.gid, st.mode), (uid, uid, HOME_MODE), "{name}");
        let who = Who::new(uid, uid, &[uid]);
        let init = fs.lookup(at, ".config/fude/init", &who).unwrap();
        assert_eq!(read_all(&mut fs, init), INIT);
    }
    assert_eq!(kind_of(&mut fs, "home/logd"), None);
    // `home/test` was there: it is left as it was (no skeleton put into it).
    let test_root = fs.lookup(home, "test", &test()).unwrap();
    assert_eq!(fs.lookup(test_root, ".config", &test()), Err(NOT_FOUND));
    // Again: nothing is missing.
    assert_eq!(fs.homes_from(passwd, &skel, NOW), Ok((3, 0)));
    // A passwd that does not read is refused.
    assert_eq!(fs.homes_from("root:0\n", &skel, NOW), Err(BAD_MESSAGE));
}

#[test]
fn desktop_state_is_unmounted_private_and_stable_across_remount() {
    let World { mut fs, .. } = world();
    let a = fs.desktop_state(1000, NOW).unwrap();
    let b = fs.desktop_state(1001, NOW).unwrap();
    assert_ne!(a, b);
    assert_eq!(kind_of(&mut fs, "desktop/state"), Some(VolumeKind::Service));
    let st = fs.stat(a).unwrap();
    assert_eq!((st.uid, st.mode), (1000, 0o700));
    put(&mut fs, a, "policy", &test(), b"one").unwrap();
    assert_eq!(put(&mut fs, a, "other", &guest(), b"no"), Err(DENIED));
    put(&mut fs, b, "policy", &guest(), b"two").unwrap();
    let mut fs = reopen(fs);
    assert_eq!(fs.desktop_state(1000, NOW).unwrap(), a);
    assert_eq!(fs.desktop_state(1001, NOW).unwrap(), b);
    let p = fs.lookup(a, "policy", &test()).unwrap();
    assert_eq!(read_all(&mut fs, p), b"one");
    assert_eq!(fs.lookup(a, "policy", &guest()), Err(DENIED));
    assert_ne!(fs.open_storage("desktop", NOW).unwrap(), a);
    fs.set_mode(a, "", 0o755, &test(), NOW).unwrap();
    assert_eq!(fs.desktop_state(1000, NOW), Err(sumi_proto::IO));
}

/// Service storage: `service/NAME`, made once, root's and its own (0/0/0700), a `Service`
/// volume; a name outside `[a-z0-9-]{1,32}` is `BAD_MESSAGE`.
#[test]
fn storage_is_made_once() {
    let World { mut fs, .. } = world();
    let first = fs.open_storage("accountd", NOW).unwrap();
    assert_eq!(fs.volume_root("service/accountd"), Ok(first));
    assert_eq!(
        kind_of(&mut fs, "service/accountd"),
        Some(VolumeKind::Service)
    );
    let st = fs.stat(first).unwrap();
    assert_eq!((st.uid, st.gid, st.mode, st.kind), (0, 0, 0o700, kind::DIR));
    let vols = fs.pool_mut().volumes().unwrap().len();
    assert_eq!(fs.open_storage("accountd", NOW), Ok(first));
    assert_eq!(fs.pool_mut().volumes().unwrap().len(), vols);
    // Its files outlive a reopen.
    put(&mut fs, first, "passwd", &root(), b"root:0:0").unwrap();
    let mut fs = reopen(fs);
    let again = fs.open_storage("accountd", NOW).unwrap();
    assert_eq!(again, first);
    let passwd = fs.lookup(again, "passwd", &root()).unwrap();
    assert_eq!(read_all(&mut fs, passwd), b"root:0:0");
    let long = "a".repeat(33);
    for bad in ["../x", "", "Accountd", "a_b", "a/b", "a.b", long.as_str()] {
        assert_eq!(fs.open_storage(bad, NOW), Err(BAD_MESSAGE), "{bad:?}");
    }
    let most = "a-0".repeat(10) + "zz";
    assert_eq!(most.len(), 32);
    fs.open_storage(&most, NOW).unwrap();
}

/// `n` files named `f0`, `f1`, … owned by `uid`, in the directory `dir` of volume `vol`,
/// committed every 64 (as `kurafsd`'s `BATCH_OPS`).
fn fill(
    fs: &mut Fs<SimDisk>,
    vol: sumi_kurafs::VolId,
    dir: sumi_kurafs::ObjId,
    n: usize,
    uid: u32,
) {
    let o = Owner {
        uid,
        gid: uid,
        mode: 0o644,
    };
    for i in 0..n {
        let name = std::format!("f{i}");
        fs.pool_mut()
            .create(vol, dir, name.as_bytes(), ObjKind::File, o, NOW)
            .unwrap();
        if i % 64 == 63 {
            fs.pool_mut().commit(NOW).unwrap();
        }
    }
    fs.pool_mut().commit(NOW).unwrap();
}

/// The directory pages [`Fs::owns_any`] reads to find uid 1005's files, `n` of them in one
/// directory of `/tmp`.
fn pages_to_find(n: usize) -> usize {
    let World { mut fs, tmp, .. } = world();
    let Node::In { vol, .. } = tmp else {
        panic!("/tmp is a volume");
    };
    let sys = Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    let big = fs
        .pool_mut()
        .create(vol, ROOT_OBJ, b"big", ObjKind::Dir, sys, NOW)
        .unwrap();
    fill(&mut fs, vol, big, n, 1005);
    WALK_PAGES.with(|p| p.set(0));
    assert_eq!(fs.owns_any(1005), Ok(true));
    WALK_PAGES.with(core::cell::Cell::get)
}

/// The final review's E: the walks never hold a whole directory (a user's huge one could make
/// `kurafsd`'s infallible allocation abort on `useradd`): they read it a page at a time and
/// stop once the answer is known. Finding a uid among the first page of a directory of five
/// pages reads no more pages than finding it as the only entry.
#[test]
fn owns_any_stops_at_the_page_that_answers() {
    let one = pages_to_find(1);
    let many = pages_to_find(4 * PAGE_ENTRIES + 1);
    assert_eq!(many, one);
}

/// The final review's E, for `REMOVE_HOME`: a home whose root holds five pages of the user's
/// files is found more than the skeleton on its root's first page.
#[test]
fn remove_home_reads_one_page_of_a_full_home() {
    let World { mut fs, .. } = world();
    let skel = skel();
    fs.make_home("bob", 1003, 1003, &skel, false, NOW).unwrap();
    let vol = fs.pool_mut().volume("home/bob").unwrap().unwrap();
    fill(&mut fs, vol, ROOT_OBJ, 4 * PAGE_ENTRIES + 1, 1003);
    WALK_PAGES.with(|p| p.set(0));
    assert_eq!(
        fs.remove_home("bob", 1003, false, &skel, NOW),
        Err(NOT_EMPTY)
    );
    assert_eq!(WALK_PAGES.with(core::cell::Cell::get), 1);
}
