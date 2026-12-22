//! 6M-6. Install the matching desktop build on a large blank test disk.
//! Create a synthetic administrator on console 1, sign in and use
//! `useradd shelltest` and `passwd shelltest`. Stop before that user's
//! first login. Copy the stopped disk to disk.img in an empty directory.
//!
//! 1. `prepare journey` adds a private document and snapshot, damages
//!    the default system on the copy, and makes a separate FAT32 disk.
//!    Use source.img as the primary for all subsequent boots.
//! 2. Inspect as the administrator. Export the contents of shelltest's
//!    home as its owner to the root of fat.img. Stop and run
//!    `journey exported`. Keep fat.img for every remaining check.
//! 3. Replace the second disk with the matching read-only installation
//!    medium. Reinstall, shut down and run `journey armed`.
//! 4. Boot the trial. Sign in as shelltest on console 1. Run
//!    `cat /home/shelltest/before-reinstall` and expect `later edition`.
//!    Run `echo kept > /home/shelltest/live`, exit and stop.
//!    Check `journey consumed`. Keep in recovery, stop and check
//!    `journey keep`. Never rerun setup or supply local accounts.

use super::*;
use sumi_accounts::files::{parse_group, parse_login_history};

/// Every volume UUID and the account files are checked by the common
/// reinstall reader. Also require the actual installed pool and boundary
/// and a repaired services.conf on the replacement alone.
pub(super) fn check(original: &mut Image, p: &mut Image, state: &str, staged: Option<VolId>) {
    assert_eq!(p.uuid(), original.uuid());
    let before = original.install_record().unwrap();
    assert_eq!(p.install_record().unwrap().provisioned, before.provisioned);
    let system = volume(original, "sys");
    assert_eq!(
        before.default_system,
        Some(
            original
                .volumes()
                .unwrap()
                .iter()
                .find(|v| v.id == system)
                .unwrap()
                .uuid
        )
    );
    let old = volume(p, "sys");
    let config = file(original, system, "etc/services.conf");
    assert!(std::str::from_utf8(&config).is_ok());
    let mut broken = config.clone();
    broken[0] = 0xff;
    assert!(file(p, old, "etc/services.conf") == broken);
    if let Some(new) = staged {
        assert!(file(p, new, "etc/services.conf") == config);
    }
    // With identical installation media both system bundles must match
    // the original. The writable application must survive in place.
    let apps = volume(p, "applications");
    let prior = volume(original, "applications");
    for (name, mode) in [
        ("Edit.app/app.toml", 0o644),
        ("Edit.app/bin/Edit", 0o755),
        ("Edit.app/resources/icon.svg", 0o644),
    ] {
        let path = format!("share/applications/{name}");
        let bytes = file(original, system, &path);
        assert!(!bytes.is_empty());
        assert!(file(original, prior, name) == bytes);
        let id = find(p, apps, name);
        assert_eq!(p.stat(apps, id).unwrap().mode, mode);
        assert!(read_file(p, apps, id) == bytes);
        if let Some(new) = staged {
            assert!(file(p, new, &path) == bytes);
        }
    }
    people(original, p, matches!(state, "consumed" | "keep"));
}

fn find(p: &mut Image, volume: VolId, path: &str) -> ObjId {
    path.split('/').fold(ROOT_OBJ, |parent, name| {
        lookup(p, volume, parent, name.as_bytes())
    })
}

fn file(p: &mut Image, volume: VolId, path: &str) -> Vec<u8> {
    let obj = find(p, volume, path);
    read_file(p, volume, obj)
}

/// Check every original home binding, the single administrator and the
/// second user's private sample. Recovery authentication never counts as
/// a console login. Only the trial adds a row, preserving the first one.
fn people(original: &mut Image, p: &mut Image, logged_in: bool) {
    let accounts = volume(p, "service/accountd");
    let passwd = contents(p, accounts, b"passwd");
    let users = parse_passwd(std::str::from_utf8(&passwd).unwrap()).unwrap();
    let group = contents(p, accounts, b"group");
    let groups = parse_group(std::str::from_utf8(&group).unwrap()).unwrap();
    let admins = &groups.iter().find(|g| g.name == "admin").unwrap().members;
    assert_eq!(admins.len(), 1);
    let admin = users.iter().find(|u| u.name == admins[0]).unwrap();
    let owner = users.iter().find(|u| u.name == "shelltest").unwrap();
    assert_eq!(users.len(), 3); // root, the initial administrator and shelltest
    assert_ne!(admin.uid, 0);
    assert_ne!(admin.uid, owner.uid);
    for user in with_homes(&users) {
        let name = format!("home/{}", user.name);
        assert_eq!(user.home, format!("/{name}"));
        for image in [&mut *original, &mut *p] {
            let home = volume(image, &name);
            let root = image.stat(home, ROOT_OBJ).unwrap();
            assert_eq!((root.uid, root.gid, root.mode), (user.uid, user.gid, 0o700));
        }
    }
    let home = volume(p, HOME);
    let note = lookup(p, home, ROOT_OBJ, NOTE);
    let stat = p.stat(home, note).unwrap();
    assert_eq!(
        (stat.uid, stat.gid, stat.mode),
        (owner.uid, owner.gid, 0o600)
    );

    let old = volume(original, "service/accountd");
    let before = contents(original, old, b"last-login");
    let history = contents(p, accounts, b"last-login");
    let first = parse_login_history(&before).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!((first[0].uid, first[0].console), (admin.uid, 1));
    if logged_in {
        let rows = parse_login_history(&history).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.contains(&first[0]));
        assert!(rows.iter().any(|r| (r.uid, r.console) == (owner.uid, 1)));
        assert_eq!(contents(p, home, b"live"), b"kept\n");
    } else {
        assert_eq!(history, before);
        assert!(p.lookup(home, ROOT_OBJ, b"live").unwrap().is_none());
    }
}
