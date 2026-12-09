//! `std`'s write side on `ramfsd` (plan 7d Task 3). The login boot runs it from `test`'s
//! session (uid 1000, gid 1000, groups `[1000, 10]`; plan 7d Task 4), whose view keeps `/boot`,
//! `/tmp` and `/home`; the session's shell (`sessiontest`) answers each line it prints as
//! `stdfs  …` (`checker` logs them).
//!
//! Without arguments it runs the cases in order and prints `<case> passed`, then
//! `all passed`; at the first case that does not hold it prints `FAILED: <case>: <reason>`
//! and exits 1.
//!
//! - `write_read_rename_remove`: `File::create` of `/home/test/big`, 100 KiB written in pieces
//!   of uneven size, read back whole and the same; renamed to `big2` (`big` is then
//!   `NotFound`); removed (`big2` is then `NotFound`).
//! - `dirs`: `create_dir_all("/home/test/a/b/c")`, a file in it, `read_dir` of `a/b/c` names
//!   it; `remove_dir` of `a` is `DirectoryNotEmpty`; `remove_dir_all` of `a` removes it all.
//! - `append_create_new_truncate`: `ab` then, opened to append, `cd`: `abcd`;
//!   `create_new` of it is `AlreadyExists`; opened with `truncate` it is empty; `set_len(10)`
//!   makes 10 zero bytes.
//! - `metadata_and_modes`: a new file is `0o644`, `test`'s, of group 1000, with a time;
//!   after `set_permissions(0o600)` its mode is `0o600`; `/home/test` is `0o700`.
//! - `others_refused` (invariant F1): `read_dir("/home/guest")` and
//!   `File::create("/home/guest/x")` are `PermissionDenied` (`guest`'s home, mode `0o700`);
//!   `File::create("/boot/x")` is `PermissionDenied` (`/boot` takes no writes).
//! - `tmp_is_shared`: `/tmp` is `0o1777`, root's; a file made in it is `test`'s.
//!
//! With `after` (Review Focus 5 `ramfs_user_limit`), once `filler` has used up `guest`'s
//! quarter: it writes 256 KiB to `/tmp/after` and reads them back (its own quarter is
//! untouched), and removing `guest`'s `/tmp/fill` is `PermissionDenied` (the sticky bit); it
//! prints `wrote after filler`. Before the write it prints `machine room N KiB`, what its
//! session can still get (ruling T6-NC1: the login boot's margin where it once ran out).

#![feature(sumi_ext)]

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::sumi::fs::{MetadataExt, PermissionsExt};
use std::process::ExitCode;

const HOME: &str = "/home/test";
const TEST_UID: u32 = 1000;
const TEST_GID: u32 = 1000;

type Case = (&'static str, fn() -> Result<(), String>);

const CASES: &[Case] = &[
    ("write_read_rename_remove", write_read_rename_remove),
    ("dirs", dirs),
    ("append_create_new_truncate", append_create_new_truncate),
    ("metadata_and_modes", metadata_and_modes),
    ("others_refused", others_refused),
    ("tmp_is_shared", tmp_is_shared),
];

fn ok<T>(r: std::io::Result<T>, what: &str) -> Result<T, String> {
    r.map_err(|e| format!("{what}: {e} ({:?})", e.kind()))
}

fn fails_with<T>(r: std::io::Result<T>, kind: ErrorKind, what: &str) -> Result<(), String> {
    match r {
        Ok(_) => Err(format!("{what}: succeeded, wanted {kind:?}")),
        Err(e) if e.kind() == kind => Ok(()),
        Err(e) => Err(format!("{what}: {e} ({:?}), wanted {kind:?}", e.kind())),
    }
}

/// `len` bytes of a pattern that differs page to page.
fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| {
            (i as u8)
                .wrapping_mul(31)
                .wrapping_add((i >> 12) as u8 ^ seed)
        })
        .collect()
}

fn write_read_rename_remove() -> Result<(), String> {
    let big = format!("{HOME}/big");
    let big2 = format!("{HOME}/big2");
    let data = pattern(100 << 10, 7);
    let mut f = ok(File::create(&big), "create big")?;
    // Pieces of uneven size: some cross pages, the largest more than one write request.
    let mut at = 0;
    for piece in [1, 4095, 5000, 40_000, 3] {
        ok(f.write_all(&data[at..at + piece]), "write a piece")?;
        at += piece;
    }
    ok(f.write_all(&data[at..]), "write the rest")?;
    drop(f);
    let back = ok(fs::read(&big), "read big")?;
    if back != data {
        return Err(format!(
            "read back {} bytes, not the {} written",
            back.len(),
            data.len()
        ));
    }
    ok(fs::rename(&big, &big2), "rename big to big2")?;
    fails_with(
        fs::metadata(&big),
        ErrorKind::NotFound,
        "big after the rename",
    )?;
    if ok(fs::read(&big2), "read big2")? != data {
        return Err("big2 is not what big was".into());
    }
    ok(fs::remove_file(&big2), "remove big2")?;
    fails_with(
        fs::metadata(&big2),
        ErrorKind::NotFound,
        "big2 after the remove",
    )
}

fn dirs() -> Result<(), String> {
    let top = format!("{HOME}/a");
    let deep = format!("{top}/b/c");
    ok(fs::create_dir_all(&deep), "create_dir_all a/b/c")?;
    ok(fs::write(format!("{deep}/f"), b"hello"), "write a/b/c/f")?;
    let names: Vec<String> = ok(fs::read_dir(&deep), "read_dir a/b/c")?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<_>>()
        .map_err(|e| format!("read_dir a/b/c: {e}"))?;
    if names != ["f"] {
        return Err(format!("a/b/c holds {names:?}"));
    }
    if !ok(fs::metadata(&deep), "metadata a/b/c")?.is_dir() {
        return Err("a/b/c is no directory".into());
    }
    fails_with(
        fs::remove_dir(&top),
        ErrorKind::DirectoryNotEmpty,
        "remove_dir a",
    )?;
    ok(fs::remove_dir_all(&top), "remove_dir_all a")?;
    fails_with(
        fs::metadata(&top),
        ErrorKind::NotFound,
        "a after remove_dir_all",
    )
}

fn append_create_new_truncate() -> Result<(), String> {
    let path = format!("{HOME}/log");
    ok(fs::write(&path, b"ab"), "write ab")?;
    let mut f = ok(
        OpenOptions::new().append(true).open(&path),
        "open to append",
    )?;
    ok(f.write_all(b"cd"), "append cd")?;
    drop(f);
    let got = ok(fs::read(&path), "read log")?;
    if got != b"abcd" {
        return Err(format!("appended: {:?}", String::from_utf8_lossy(&got)));
    }
    fails_with(
        OpenOptions::new().write(true).create_new(true).open(&path),
        ErrorKind::AlreadyExists,
        "create_new of log",
    )?;
    let f = ok(
        OpenOptions::new().write(true).truncate(true).open(&path),
        "open to truncate",
    )?;
    if ok(f.metadata(), "metadata after truncate")?.len() != 0 {
        return Err("truncate left bytes".into());
    }
    ok(f.set_len(10), "set_len 10")?;
    drop(f);
    let mut back = Vec::new();
    ok(
        File::open(&path).and_then(|mut f| f.read_to_end(&mut back)),
        "read after set_len",
    )?;
    if back != [0u8; 10] {
        return Err(format!("after set_len: {back:?}"));
    }
    ok(fs::remove_file(&path), "remove log")
}

fn metadata_and_modes() -> Result<(), String> {
    let path = format!("{HOME}/modes");
    ok(fs::write(&path, b"x"), "write modes")?;
    let m = ok(fs::metadata(&path), "metadata of a new file")?;
    if (m.mode(), m.uid(), m.gid()) != (0o644, TEST_UID, TEST_GID) {
        return Err(format!(
            "a new file: mode {:o}, uid {}, gid {}",
            m.mode(),
            m.uid(),
            m.gid()
        ));
    }
    if m.mtime_ns() == 0 || m.modified().is_err() {
        return Err("a new file has no time".into());
    }
    ok(
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)),
        "set_permissions 0o600",
    )?;
    let m = ok(fs::metadata(&path), "metadata after set_permissions")?;
    if m.permissions().mode() != 0o600 || m.permissions().readonly() {
        return Err(format!(
            "after set_permissions: {:o}",
            m.permissions().mode()
        ));
    }
    let home = ok(fs::metadata(HOME), "metadata of the home")?;
    if (home.mode(), home.uid()) != (0o700, TEST_UID) {
        return Err(format!(
            "the home: mode {:o}, uid {}",
            home.mode(),
            home.uid()
        ));
    }
    ok(fs::remove_file(&path), "remove modes")
}

fn others_refused() -> Result<(), String> {
    fails_with(
        fs::read_dir("/home/guest"),
        ErrorKind::PermissionDenied,
        "read_dir(/home/guest)",
    )?;
    fails_with(
        File::create("/home/guest/x"),
        ErrorKind::PermissionDenied,
        "File::create(/home/guest/x)",
    )?;
    fails_with(
        File::create("/boot/x"),
        ErrorKind::PermissionDenied,
        "File::create(/boot/x)",
    )
}

fn tmp_is_shared() -> Result<(), String> {
    let tmp = ok(fs::metadata("/tmp"), "metadata of /tmp")?;
    if (tmp.mode(), tmp.uid()) != (0o1777, 0) {
        return Err(format!("/tmp: mode {:o}, uid {}", tmp.mode(), tmp.uid()));
    }
    let path = "/tmp/stdfs";
    ok(fs::write(path, b"shared"), "write /tmp/stdfs")?;
    let m = ok(fs::metadata(path), "metadata of /tmp/stdfs")?;
    if m.uid() != TEST_UID {
        return Err(format!("/tmp/stdfs is uid {}'s", m.uid()));
    }
    ok(fs::remove_file(path), "remove /tmp/stdfs")
}

/// What the machine has left for `test`'s session (ruling T6-NC1, as `filler` measures it at
/// its stop): 256 KiB memory objects made until one is refused, or 32 MiB, then given back.
/// It counts what is left of the session's own reserve too.
fn machine_room() -> u64 {
    const STEP: u64 = 256 << 10;
    const MOST: u64 = 32 << 20;
    let mut held = Vec::with_capacity((MOST / STEP) as usize);
    let mut room = 0;
    while room < MOST {
        match sumi_rt::vmo_create(STEP) {
            Ok(h) => {
                held.push(h);
                room += STEP;
            }
            Err(_) => break,
        }
    }
    for h in held {
        let _ = sumi_rt::handle_close(h);
    }
    room
}

/// After `filler`: `test`'s own quarter is untouched by `guest`'s.
fn after() -> Result<(), String> {
    println!("machine room {} KiB", machine_room() >> 10);
    let data = pattern(256 << 10, 3);
    ok(fs::write("/tmp/after", &data), "write /tmp/after")?;
    if ok(fs::read("/tmp/after"), "read /tmp/after")? != data {
        return Err("/tmp/after reads back otherwise".into());
    }
    fails_with(
        fs::remove_file("/tmp/fill"),
        ErrorKind::PermissionDenied,
        "remove guest's /tmp/fill",
    )?;
    ok(fs::remove_file("/tmp/after"), "remove /tmp/after")
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("after") {
        return match after() {
            Ok(()) => {
                println!("wrote after filler");
                ExitCode::SUCCESS
            }
            Err(why) => {
                println!("FAILED: after: {why}");
                ExitCode::FAILURE
            }
        };
    }
    for &(name, case) in CASES {
        if let Err(why) = case() {
            println!("FAILED: {name}: {why}");
            return ExitCode::FAILURE;
        }
        println!("{name} passed");
    }
    println!("all passed");
    ExitCode::SUCCESS
}
