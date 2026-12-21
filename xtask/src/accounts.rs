//! The first accounts (consoles spec §16.3; plan 7d Task 2, ruling K10): xtask hashes the
//! passwords on the Mac and makes the accounts files, `passwd`, `group` and the hash file
//! (`name:phc`). Since KuraFS 6M-2 they go into no image: no boot module or ESP holds account
//! files or hashes (invariant K-R6). The image keeps them in xtask's memory
//! (`image::Image::seed`), and each new disposable pool it boots with gets them directly
//! (`kura::make_image`): `accountd`'s record in its storage `service/accountd`, and the public
//! copies in `etc`.
//!
//! The accounts come from a host file, one user per line,
//! `name:uid:gid:full name:shell:groups:password` (groups comma-separated; the password is the
//! rest of the line, any characters; home is `/home/<name>`; blank lines and `#` comments
//! skipped):
//! - `conf/accounts.local` (the owner's, git-ignored) for the normal image that `cargo xtask
//!   build` and `screenshot` make, and for the 128 MiB `kura-image` development disk.
//!   The x86 disposable interactive login disk and `kura-image --run --seed-accounts`
//!   require a nonempty file. A normal persistent `run` never imports local users.
//!   The default `kura-image --run` leaves administrator setup to Sumi.
//! - `user/testconf/accounts` (committed: the test users, never in a normal image) for the
//!   login boot and automated desktop checks.
//! - Nothing for every other image `cargo xtask test` makes: root alone. **`cargo xtask test`
//!   never reads `conf/accounts.local`** ([`source`]).
//!
//! Root is always there, `root:0:0:root:/home/root:/bin/fude`, with an empty hash: it
//! cannot log in (spec §16.3). Groups: `root` (0), `admin` (10) with the users that list it,
//! a group of each user's own name and gid, and any other group a user lists, numbered from
//! [`EXTRA_GID_BASE`]. A user in more than 16 groups, its own included, is refused
//! ([`check_groups`]). Salts are 16 bytes from the Mac's random source (`OsRng`).
//!
//! Nothing here prints, logs or puts in an error a password or a hash: errors name the file,
//! the line and the rule.

use std::fs;
use std::path::Path;

use password_hash::rand_core::{OsRng, RngCore};
use sumi_abi::MAX_GROUPS;
use sumi_accounts::files::{self, Group, User};
use sumi_accounts::{Accounts, SALT_LEN, Zeroizing};

use crate::image::Ramdisk;

/// The owner's accounts file (git-ignored).
pub const LOCAL: &str = "conf/accounts.local";
/// The test users.
pub const TEST: &str = "user/testconf/accounts";
/// The first gid of the groups the accounts file names besides `admin` and the users' own.
const EXTRA_GID_BASE: u32 = 100;
// Every user's shell field says this unless the file says otherwise: Fude, in the system
// image (`/sys/bin/fude`, seen as `/bin/fude`; phase 7.7 Task 4), as `sumi_accounts` has it.
use sumi_accounts::ROOT_SHELL;
/// Where Fude was before phase 7.7: a file that still names it (the owner's
/// `conf/accounts.local` is theirs, never rewritten here) gets [`ROOT_SHELL`].
const OLD_FUDE: &str = "/boot/bin/fude";

/// Whose accounts an image holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Real shell on a disposable disk. Exclude sessiontest accounts.
    Desktop,
    /// The two Fude users for the automated login and turnover checks.
    GraphicalTest,
    /// Explicit local seeding that must support login requires a nonempty file.
    RequiredOwner,
    /// `conf/accounts.local` if it is there, else root alone.
    Owner,
    /// `user/testconf/accounts`.
    Test,
    /// Root alone.
    RootOnly,
}

/// Only local builds of the normal image and interactive graphical login
/// may read the owner's file. All automated boots pass `owner = false` (K10).
pub fn source(which: Ramdisk, owner: bool) -> Source {
    match which {
        Ramdisk::Graphical if owner => Source::RequiredOwner,
        Ramdisk::Graphical => Source::GraphicalTest,
        Ramdisk::Desktop | Ramdisk::Terminal | Ramdisk::DesktopControl => Source::Desktop,
        Ramdisk::Login | Ramdisk::Doom => Source::Test,
        Ramdisk::Normal if owner => Source::Owner,
        _ => Source::RootOnly,
    }
}

/// One line of an accounts file.
pub struct Account {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub full_name: String,
    pub shell: String,
    pub groups: Vec<String>,
    /// Cleared when dropped.
    pub password: Zeroizing<String>,
}

/// Everything but the password.
impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("name", &self.name)
            .field("uid", &self.uid)
            .field("gid", &self.gid)
            .field("full_name", &self.full_name)
            .field("shell", &self.shell)
            .field("groups", &self.groups)
            .finish_non_exhaustive()
    }
}

/// The accounts of an accounts file's `text`; `file` names it in errors, which give only the
/// line and the rule, never the line's text.
pub fn parse(file: &str, text: &str) -> Result<Vec<Account>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let err = |why: &str| format!("{file}: line {n}: {why}");
        let fields: Vec<&str> = line.splitn(7, ':').collect();
        let &[name, uid, gid, full_name, shell, groups, password] = fields.as_slice() else {
            return Err(err("not seven fields"));
        };
        if !files::valid_name(name) {
            return Err(err("bad user name"));
        }
        if name == "root" {
            return Err(err("root is made by xtask"));
        }
        let id = |s: &str, what: &str| {
            s.parse::<u32>()
                .ok()
                .filter(|_| s.bytes().all(|b| b.is_ascii_digit()))
                .ok_or_else(|| err(what))
        };
        let (uid, gid) = (id(uid, "bad uid")?, id(gid, "bad gid")?);
        if uid == 0 {
            return Err(err("uid 0 is root's"));
        }
        // Uids 1–999 are the system's, 1000 and up people's (spec §16.2); `kurafsd` makes homes
        // only for people (final review M5).
        if uid < sumi_accounts::FIRST_PERSON {
            return Err(err("uid under 1000 is a system uid"));
        }
        // The recovery console reads as this group with no password (KuraFS 6J-6b).
        if files::reserved(gid) {
            return Err(err("gid is the recovery console's"));
        }
        let mut list = Vec::new();
        for g in groups.split(',').filter(|g| !g.is_empty()) {
            if !files::valid_name(g) {
                return Err(err("bad group name"));
            }
            if !list.iter().any(|x| x == g) {
                list.push(g.to_string());
            }
        }
        if password.is_empty() {
            return Err(err("empty password"));
        }
        if password.len() > sumi_accounts::PASSWORD_MAX {
            return Err(err("password too long"));
        }
        out.push(Account {
            name: name.to_string(),
            uid,
            gid,
            full_name: full_name.to_string(),
            shell: if shell.is_empty() || shell == OLD_FUDE {
                ROOT_SHELL.to_string()
            } else {
                shell.to_string()
            },
            groups: list,
            password: Zeroizing::new(password.to_string()),
        });
    }
    Ok(out)
}

/// The accounts of the file at `path`.
pub fn read(path: &Path) -> Result<Vec<Account>, String> {
    let text = Zeroizing::new(
        fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?,
    );
    parse(&path.display().to_string(), &text)
}

/// The three files' text.
#[derive(Clone)]
pub struct Files {
    pub passwd: String,
    pub group: String,
    /// The hash file (`name:phc`).
    pub hashes: String,
}

/// The accounts files of `accounts` plus root, each password hashed with a salt from `salt`.
/// They are checked by loading them as `accountd` will (`Accounts::load`): an error names the
/// file and the line, nothing else.
pub fn files(
    accounts: &[Account],
    mut salt: impl FnMut() -> [u8; SALT_LEN],
) -> Result<Files, String> {
    // The base every installation starts from, as `accountd`'s first-administrator setup
    // starts from it too (KuraFS 6M-3b): root and the groups root and admin.
    let base = Accounts::base();
    let mut users = base.users().to_vec();
    let mut groups = base.groups().to_vec();
    for a in accounts {
        users.push(User {
            name: a.name.clone(),
            uid: a.uid,
            gid: a.gid,
            full_name: a.full_name.clone(),
            home: format!("/home/{}", a.name),
            shell: a.shell.clone(),
        });
        if !groups.iter().any(|g| g.gid == a.gid) {
            groups.push(Group {
                name: a.name.clone(),
                gid: a.gid,
                members: Vec::new(),
            });
        }
    }
    // The groups each user lists: its own needs no listing; any other is made if new.
    for a in accounts {
        for name in &a.groups {
            let own = groups.iter().any(|g| g.gid == a.gid && &g.name == name);
            if own {
                continue;
            }
            let at = match groups.iter().position(|g| &g.name == name) {
                Some(at) => at,
                None => {
                    let gid = (EXTRA_GID_BASE..)
                        .find(|gid| !groups.iter().any(|g| g.gid == *gid))
                        .unwrap_or(EXTRA_GID_BASE);
                    groups.push(Group {
                        name: name.clone(),
                        gid,
                        members: Vec::new(),
                    });
                    groups.len() - 1
                }
            };
            groups[at].members.push(a.name.clone());
        }
    }
    check_groups(&users, &groups)?;
    let mut hashes = vec![("root".to_string(), String::new())];
    for a in accounts {
        let phc = sumi_accounts::hash(a.password.as_bytes(), &salt())
            .map_err(|e| format!("{}: cannot hash a password: {e:?}", a.name))?;
        hashes.push((a.name.clone(), phc));
    }
    let out = Files {
        passwd: files::write_passwd(&users),
        group: files::write_group(&groups),
        hashes: files::write_hashes(&hashes),
    };
    if let Err(e) = Accounts::load(&out.passwd, &out.group, &out.hashes) {
        return Err(format!(
            "the accounts make a bad etc/{}: line {}: {}",
            e.file, e.line.line, e.line.why
        ));
    }
    Ok(out)
}

/// Refuses an image with a user in more than [`MAX_GROUPS`] groups, its primary group included
/// (counted as `Accounts::groups_of` counts; phase 7.6 spec §5.2, ruling 76-D14): `std` and
/// `logind` hold 16, so that user could never start a session, and `accountd` would not load
/// the files. The error names the user and the count.
pub fn check_groups(users: &[User], groups: &[Group]) -> Result<(), String> {
    for u in users {
        let n = 1 + groups
            .iter()
            .filter(|g| g.gid != u.gid && g.members.contains(&u.name))
            .count();
        if n > MAX_GROUPS {
            return Err(format!(
                "user {} is in {n} groups; at most {MAX_GROUPS}, the primary group included",
                u.name
            ));
        }
    }
    Ok(())
}

/// The record `accountd` saves for the first administrator `name` (no full name) with the
/// password `password` (KuraFS 6M-3b-2): `Accounts::first_admin`'s, the hash made with `salt`.
/// For the `normal-firstboot-cut` boot's disk, the state a cut between that save and the
/// provisioning mark leaves; the password is the boot's own test value, never an owner's.
pub fn first_admin_files(
    name: &str,
    password: &str,
    salt: [u8; SALT_LEN],
) -> Result<Files, String> {
    let phc = sumi_accounts::hash(password.as_bytes(), &salt)
        .map_err(|e| format!("{name}: cannot hash a password: {e:?}"))?;
    let record = Accounts::first_admin(name, "", phc)
        .map_err(|e| format!("{name}: not a first administrator: {e:?}"))?
        .record();
    Ok(Files {
        passwd: record.passwd,
        group: record.group,
        hashes: record.hashes.to_string(),
    })
}

/// [`first_admin_files`] with a fresh salt.
pub fn first_admin_files_salted(name: &str, password: &str) -> Result<Files, String> {
    first_admin_files(name, password, os_salt())
}

/// 16 bytes from the Mac's random source.
fn os_salt() -> [u8; SALT_LEN] {
    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    salt
}

/// The accounts files of `source`'s accounts, each password hashed with a fresh salt
/// ([`files`]), for xtask to write directly into a new disposable pool (KuraFS 6M-2), never
/// into an image.
pub fn files_for(root: &Path, source: Source) -> Result<Files, String> {
    let accounts = match source {
        Source::RootOnly => Vec::new(),
        Source::RequiredOwner => {
            let accounts = read(&root.join(LOCAL))?;
            if accounts.is_empty() {
                return Err(format!(
                    "local account seeding needs at least one account in {LOCAL}"
                ));
            }
            accounts
        }
        Source::GraphicalTest => read(&root.join(TEST))?
            .into_iter()
            .filter(|a| matches!(a.name.as_str(), "shelltest" | "guest"))
            .map(|mut a| {
                a.shell = ROOT_SHELL.into();
                a
            })
            .collect(),
        Source::Desktop => read(&root.join(TEST))?
            .into_iter()
            .filter(|a| a.name == "shelltest")
            .collect(),
        Source::Test => read(&root.join(TEST))?,
        Source::Owner => {
            let local = root.join(LOCAL);
            if local.exists() {
                read(&local)?
            } else {
                println!("xtask: no {LOCAL}; nobody can log in");
                Vec::new()
            }
        }
    };
    files(&accounts, os_salt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const PASSWORD: &str = "a:colon and spaces";

    /// KuraFS 6M-3b-2: the `normal-firstboot-cut` boot's record is `accountd`'s first
    /// administrator's (`Accounts::first_admin`): carol, uid and gid 1000, in `admin`, a hash
    /// for her and none for root, the password nowhere in it; `root` is refused.
    #[test]
    fn the_first_administrator_s_files_are_accountd_s_record() {
        let f = first_admin_files("carol", "sumi-firstboot-test", [7; SALT_LEN]).unwrap();
        let a = Accounts::load(&f.passwd, &f.group, &f.hashes).unwrap();
        assert!(f.passwd.contains("carol:1000:1000::/home/carol:/bin/fude"));
        assert!(f.group.contains("admin:10:carol"));
        assert!(a.hash_of("carol").is_some() && a.hash_of("root").is_none());
        assert!(!f.hashes.contains("sumi-firstboot-test"));
        assert!(first_admin_files("root", "x", [7; SALT_LEN]).is_err());
    }

    /// KuraFS 6M-3b: xtask's accounts start from the same base as `accountd`'s first
    /// administrator: with no account listed, the files are exactly `Accounts::base`'s record.
    #[test]
    fn the_files_start_from_the_shared_base() {
        let out = files(&[], || [0; SALT_LEN]).unwrap();
        let base = Accounts::base().record();
        assert_eq!(out.passwd, base.passwd);
        assert_eq!(out.group, base.group);
        assert_eq!(out.hashes, *base.hashes);
    }

    /// A fixture file under the target directory (never `conf/`), removed when dropped.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str, text: &str) -> Fixture {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../target/xtask-tests")
                .join(format!("{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join("accounts.local");
            fs::write(&path, text).unwrap();
            Fixture(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Some(dir) = self.0.parent() {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }

    fn local() -> String {
        format!(
            "# the owner's\n\njeff:1000:1000:Jeff W:/boot/bin/fude:jeff,admin,wheel:{PASSWORD}\n\
             kid:1001:1001::/boot/bin/sh:wheel:x\n"
        )
    }

    #[test]
    fn accounts_local_writes_three_files() {
        let fixture = Fixture::new("three", &local());
        let accounts = read(&fixture.0).unwrap();
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].groups, ["jeff", "admin", "wheel"]);
        assert_eq!(accounts[1].full_name, "");
        let f = files(&accounts, || [9u8; SALT_LEN]).unwrap();
        assert_eq!(
            f.passwd,
            "root:0:0:root:/home/root:/bin/fude\n\
             jeff:1000:1000:Jeff W:/home/jeff:/bin/fude\n\
             kid:1001:1001::/home/kid:/boot/bin/sh\n"
        );
        assert_eq!(
            f.group,
            "root:0:\nadmin:10:jeff\njeff:1000:\nkid:1001:\nwheel:100:jeff,kid\n"
        );
        let loaded = Accounts::load(&f.passwd, &f.group, &f.hashes).unwrap();
        assert_eq!(loaded.hash_of("root"), None, "root cannot log in");
        let phc = loaded.hash_of("jeff").unwrap();
        assert_eq!(sumi_accounts::cost_of(phc), Some(sumi_accounts::PARAMS));
        assert!(sumi_accounts::verify(phc, PASSWORD.as_bytes()));
        assert!(sumi_accounts::verify(loaded.hash_of("kid").unwrap(), b"x"));
        assert_eq!(loaded.groups_of(1000), Some(vec![1000, 10, 100]));
        // The test users, from the committed fixture.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let test = read(&root.join(TEST)).unwrap();
        let f = files(&test, os_salt).unwrap();
        let loaded = Accounts::load(&f.passwd, &f.group, &f.hashes).unwrap();
        let t = loaded.user_by_name("test").unwrap();
        assert_eq!((t.uid, t.gid, t.home.as_str()), (1000, 1000, "/home/test"));
        assert_eq!(loaded.groups_of(1000), Some(vec![1000, 10]));
        let g = loaded.user_by_name("guest").unwrap();
        assert_eq!((g.uid, g.gid), (1001, 1001));
        assert_eq!(
            loaded.groups_of(1001),
            Some(vec![1001]),
            "guest is no admin"
        );
        // Ruling L24(b): `shelltest`, whose shell is Fude, in `admin` (plan 7e).
        let s = loaded.user_by_name("shelltest").unwrap();
        assert_eq!(
            (s.uid, s.gid, s.home.as_str(), s.shell.as_str()),
            (1002, 1002, "/home/shelltest", "/bin/fude")
        );
        assert_eq!(loaded.groups_of(1002), Some(vec![1002, 10]));
        for name in ["test", "guest", "shelltest"] {
            assert!(sumi_accounts::verify(
                loaded.hash_of(name).unwrap(),
                b"sumi-test-password"
            ));
        }
    }

    /// Invariant A1: the files anyone reads hold no password and no hash; the hash file is the
    /// private file, never under `etc/`.
    #[test]
    fn no_password_in_public_files() {
        let fixture = Fixture::new("public", &local());
        let accounts = read(&fixture.0).unwrap();
        let f = files(&accounts, os_salt).unwrap();
        let loaded = Accounts::load(&f.passwd, &f.group, &f.hashes).unwrap();
        let hash = loaded.hash_of("jeff").unwrap().to_string();
        for public in [&f.passwd, &f.group] {
            assert!(!public.contains(PASSWORD));
            assert!(!public.contains(&hash));
            assert!(!public.contains("$argon2"));
        }
        assert!(f.hashes.contains(&hash));
        // Root alone reads no file at all.
        let root_only = files_for(Path::new("/nonexistent"), Source::RootOnly).unwrap();
        assert_eq!(root_only.hashes, "root:\n");
        // Errors name the line and the rule, never the password.
        let err = parse("x", &format!("jeff:1000:1000:J:/s::{PASSWORD}\nbad\n")).unwrap_err();
        assert_eq!(err, "x: line 2: not seven fields");
        let err = parse("x", &format!("Jeff:1:1::/s::{PASSWORD}\n")).unwrap_err();
        assert!(!err.contains(PASSWORD) && !err.contains("Jeff"), "{err}");
    }

    #[test]
    fn graphical_login_seeds_only_the_selected_accounts() {
        let fixture = Fixture::new("graphical", &local());
        let root = fixture.0.parent().unwrap();
        let owner = root.join(LOCAL);
        let test = root.join(TEST);
        fs::create_dir_all(owner.parent().unwrap()).unwrap();
        fs::create_dir_all(test.parent().unwrap()).unwrap();
        fs::rename(&fixture.0, &owner).unwrap();
        // No test file exists. Verify a local password and group membership.
        let make = |interactive| {
            let f = files_for(root, source(Ramdisk::Graphical, interactive)).unwrap();
            Accounts::load(&f.passwd, &f.group, &f.hashes).unwrap()
        };
        let local = make(true);
        assert!(sumi_accounts::verify(
            local.hash_of("jeff").unwrap(),
            PASSWORD.as_bytes()
        ));
        assert_eq!(local.groups_of(1000), Some(vec![1000, 10, 100]));
        assert!(local.user_by_name("shelltest").is_none());
        assert!(local.user_by_name("guest").is_none());

        // A malformed local file cannot break the automated image.
        fs::write(&owner, "invalid").unwrap();
        fs::write(&test, include_str!("../../user/testconf/accounts")).unwrap();
        let automated = make(false);
        for name in ["shelltest", "guest"] {
            assert_eq!(automated.user_by_name(name).unwrap().shell, ROOT_SHELL);
        }
        assert!(automated.user_by_name("jeff").is_none());
        assert!(automated.user_by_name("test").is_none());
    }

    #[test]
    fn interactive_login_never_falls_back_to_test_users() {
        let fixture = Fixture::new("no-login", "# no accounts yet\n");
        let root = fixture.0.parent().unwrap();
        let test = root.join(TEST);
        fs::create_dir_all(test.parent().unwrap()).unwrap();
        fs::write(&test, include_str!("../../user/testconf/accounts")).unwrap();
        let owner = root.join(LOCAL);
        fs::create_dir_all(owner.parent().unwrap()).unwrap();
        let seed = || files_for(root, source(Ramdisk::Graphical, true)).map(|_| ());
        assert!(seed().is_err());
        fs::rename(&fixture.0, &owner).unwrap();
        assert!(seed().is_err());
        fs::write(owner, "invalid").unwrap();
        assert!(seed().is_err());
    }

    /// Ruling K10: every automated image has root alone or the test users.
    #[test]
    fn test_images_never_read_the_owners_file() {
        for which in [
            Ramdisk::Normal,
            Ramdisk::Services,
            Ramdisk::Consoles,
            Ramdisk::Login,
            Ramdisk::Doom,
            Ramdisk::Desktop,
            Ramdisk::DesktopControl,
            Ramdisk::Terminal,
            Ramdisk::Graphical,
            Ramdisk::Kura,
        ] {
            assert!(
                !matches!(source(which, false), Source::Owner | Source::RequiredOwner),
                "{which:?}"
            );
        }
        assert_eq!(source(Ramdisk::Normal, false), Source::RootOnly);
        assert_eq!(source(Ramdisk::Login, false), Source::Test);
        assert_eq!(source(Ramdisk::Normal, true), Source::Owner);
        assert_eq!(source(Ramdisk::Login, true), Source::Test);
        // The Doom boot logs the test users in too (plan 7.5 Task 3).
        assert_eq!(source(Ramdisk::Doom, true), Source::Test);
        // Root alone: one user, root, that cannot log in.
        let f = files(&[], os_salt).unwrap();
        assert_eq!(f.passwd, "root:0:0:root:/home/root:/bin/fude\n");
        assert_eq!(f.group, "root:0:\nadmin:10:\n");
        assert_eq!(f.hashes, "root:\n");
    }

    /// Phase 7.7 Task 4: Fude is `/bin/fude` now; an accounts file written before (the owner's,
    /// `conf/accounts.local`) that names `/boot/bin/fude` as a shell gets `/bin/fude`, and a
    /// file that names none gets the default; any other shell is kept as it is.
    #[test]
    fn the_old_fude_shell_becomes_bin_fude() {
        let text = format!(
            "a:1000:1000::/boot/bin/fude:admin:{PASSWORD}\n\
             b:1001:1001::/bin/fude:admin:{PASSWORD}\n\
             c:1002:1002:::{PASSWORD}\n\
             d:1003:1003::/boot/bin/fudex:admin:{PASSWORD}\n\
             e:1004:1004::/boot/bin/sh:admin:{PASSWORD}\n"
        );
        let shells: Vec<String> = parse("t", &text)
            .unwrap()
            .into_iter()
            .map(|a| a.shell)
            .collect();
        assert_eq!(
            shells,
            [
                "/bin/fude",
                "/bin/fude",
                "/bin/fude",
                "/boot/bin/fudex",
                "/boot/bin/sh"
            ]
        );
    }

    /// Spec §5.2 (ruling 76-D14): an image with a user in more than 16 groups (the primary
    /// group included) is not built: `std` and `logind` hold 16, so that user could never
    /// start a session. The error names the user and the count; 16 build.
    #[test]
    fn seventeen_groups_refuse_the_build() {
        let extra = |n: usize| {
            (0..n)
                .map(|i| format!("g{i}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        // Its own group and 15 others: 16.
        let accounts = parse(
            "t",
            &format!("jeff:1000:1000::/bin/fude:{}:pw\n", extra(15)),
        )
        .unwrap();
        let f = files(&accounts, || [0; SALT_LEN]).unwrap();
        let loaded = Accounts::load(&f.passwd, &f.group, &f.hashes).unwrap();
        assert_eq!(loaded.groups_of(1000).unwrap().len(), 16);
        // The record of what xtask wrote is what it wrote (spec §5.2, ruling 76-D13).
        let record = loaded.record();
        assert_eq!(
            (record.passwd, record.group, record.hashes.to_string()),
            (f.passwd, f.group, f.hashes)
        );
        // Listing its own group does not count twice.
        let text = format!("jeff:1000:1000::/bin/fude:jeff,{}:pw\n", extra(15));
        assert!(files(&parse("t", &text).unwrap(), || [0; SALT_LEN]).is_ok());
        // One more: 17.
        let text = format!("jeff:1000:1000::/bin/fude:admin,{}:pw\n", extra(15));
        let err = files(&parse("t", &text).unwrap(), || [0; SALT_LEN])
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            err,
            "user jeff is in 17 groups; at most 16, the primary group included"
        );
    }

    #[test]
    fn bad_accounts_files_are_refused() {
        let refused = |text: &str, why: &str| {
            let err = parse("f", text).map(|_| ()).unwrap_err();
            assert!(err.ends_with(why), "{err}");
        };
        refused("root:5:5::/s::pw\n", "root is made by xtask");
        refused("a:0:5::/s::pw\n", "uid 0 is root's");
        // 1–999 are system uids (spec §16.2): a person gets no home there (final review M5).
        refused("a:5:5::/s::pw\n", "uid under 1000 is a system uid");
        refused("a:999:999::/s::pw\n", "uid under 1000 is a system uid");
        refused("a:1000:90::/s::pw\n", "gid is the recovery console's");
        assert!(parse("f", "a:1000:5::/s::pw\n").is_ok());
        refused("a:x:5::/s::pw\n", "bad uid");
        refused("a:1005:+5::/s::pw\n", "bad gid");
        refused("a:1005:5::/s:Bad:pw\n", "bad group name");
        refused("a:1005:5::/s::\n", "empty password");
        refused(
            &format!("a:1005:5::/s::{}\n", "p".repeat(257)),
            "password too long",
        );
        // Two users with one uid: caught when the files are checked.
        let accounts = parse("f", "a:1000:1000::/s::pw\nb:1000:1001::/s::pw\n").unwrap();
        let err = files(&accounts, || [0; SALT_LEN]).map(|_| ()).unwrap_err();
        assert_eq!(
            err,
            "the accounts make a bad etc/passwd: line 3: duplicate uid"
        );
    }
}
