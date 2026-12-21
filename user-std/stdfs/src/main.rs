//! `std`'s write side on `ramfsd` (plan 7d Task 3), and the system image as a session sees
//! it (phase 7.7 Task 3). The login boot runs it from `test`'s session (uid 1000, gid 1000,
//! groups `[1000, 10]`; plan 7d Task 4), whose view keeps `/boot`, `/sys`, `/bin`, `/tmp` and
//! `/home`; the session's shell (`sessiontest`) answers each line it prints as `stdfs  …`
//! (`checker` logs them).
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
//! - `set_times_reaches_the_server` (phase 7.6 §5.11; pre-flight A13): on a file of `/tmp`
//!   `File::set_times` (a modification time) and `FileExt::set_modified_now` are sent to
//!   `ramfsd` (`SET_TIMES`, answered since Task 6): the first sets exactly the time given
//!   (read back through `metadata`, to the nanosecond), the second the server's own time now
//!   (not the given one, and not before the file was made). Before Task 6 both failed with
//!   `status_error`'s `UNSUPPORTED` message, `the node does not support the request`.
//! - `sys_tree` (phase 7.7 Task 3, invariant N11): `/sys/etc/image` reads
//!   `sumi system image 1`; `/sys` lists `bin` and `etc`; `/bin` and `/sys/bin` list the same
//!   names, among them `fude`, `ls` and `stdfs` (phase 7.7 Task 4). The C library is there
//!   (phase 7.7 Task 6): `/sys/etc` also lists `ld-musl-x86_64.path`, which lists the system and installation libraries;
//!   `/sys/lib` lists `libc.so`, `ld-musl-x86_64.so.1` (two names of one file: the same
//!   length) and the four start files. The compiler is there (phase 7.8 Task 10): the
//!   headers (`/sys/include/stdio.h`, `sumi-posix`'s `/sys/include/sumi/interrupt.h`), TCC's
//!   own folder (`/sys/lib/tcc/include/tccdefs.h`, `/sys/lib/tcc/libtcc1.a`), each a file
//!   with bytes, and `/bin/cc` and `/bin/tcc` hold the same bytes. Since phase 10 stage 4
//!   (Task 7; ruling R92) they are two files of the volume `sys`, one service and two file
//!   ids: xtask writes each second name as its own file until Kura has links or `CLONE`.
//! - `sys_read_only`: creating `/sys/x` and `/bin/x` is `PermissionDenied`, and so is opening
//!   `/sys/etc/image` to write; making a directory in `/sys` and removing `/sys/etc/image`
//!   fail, and the file reads as before.
//! - `sys_ids` (invariant P8; the file protocol itself, through `sumi-rt`): two opens of
//!   `/sys/etc/image` stat to one `(service_id, file_id)`, the service's not 0; `/sys/etc`
//!   has another file id; `/bin` and `/sys/bin` are one directory (one pair); a file of
//!   `/tmp` and one of `/boot` have other service ids, all three different.
//! - `sys_slice` (invariants N11, M12): `GetSlice` on `/sys/etc/image` answers 20 bytes and
//!   an object of exactly one page; mapped read-only it reads the text, then zeros; it maps
//!   executable; a writable mapping and a `vmo_write` are `AccessDenied`. 300 more
//!   `GetSlice`s, every handle kept, are all answered, each with the file's size (since
//!   phase 10 stage 4, Task 7, `kurafsd` serves `/sys` from the sealed volume `sys`: one
//!   frozen version of the file, made at the first ask and answered as a duplicate of one
//!   handle after it, so the 300 cost it no new version; that a version is made once is
//!   `sumi-kurafs-serve`'s host test `cache_same_key_same_handle`, as this program cannot
//!   tell two objects apart). `GetSlice` on `/boot/etc/console.conf`, on a file of `/tmp`
//!   and on the directory `/sys/etc` is `UNSUPPORTED`.
//! - `bin_and_sys_bin_agree` (invariant P8; Review Focus 2): `/bin/ls` and `/sys/bin/ls`
//!   stat to one `(service_id, file_id)` (`/bin` is `sys`'s directory `bin`), and a
//!   `GetSlice` of each answers the same size, the file's.
//! - `tmp_snapshot_rules` (phase 7.8 Task 5; invariants F1, F2, J13; Review Focus 3 and 5;
//!   it was `tmp_gives_no_object`): a copy of a real program (`/bin/chello`) written to `/tmp`.
//!   Mode `0o644`: `GetSnapshot` is `ACCESS_DENIED` and `Command` fails with
//!   `PermissionDenied` (the execute bit). Mode `0o755`: `GetSlice` and `GetVmo` are still
//!   `UNSUPPORTED` (`ramfsd` shares no file and copies none for any use); `GetSnapshot` gives
//!   the file's size and a handle with exactly `VMO_FROZEN_RIGHTS` (each of those rights, and
//!   no other, can be duplicated from it); `vmo_write` and a `MAP_WRITE` mapping are refused;
//!   the object is whole pages, which hold the file's bytes and **zeros from its end to the
//!   page's end**; the quota it came with is charged the file's pages while the handle lives
//!   and nothing once it is closed. A quota one page too small: `NO_SPACE`, nothing charged.
//!   `GetSnapshot` with no handle, or with two quotas, is `BAD_MESSAGE` and charges neither;
//!   on a connection that may not read (the file `0o300`, opened to write) it is
//!   `ACCESS_DENIED` though the bit is there (Task 5's review, m4).
//!   A file of 5 bytes with the bit: a one-page snapshot holding them, then zeros; `Command`
//!   fails with `InvalidInput` (too short to be a program) and the job's settled frames are
//!   what they were. An empty file with the bit: size 0 and no handle; `Command` fails the
//!   same way.
//! - `sys_start` (phase 7.7 Task 5, invariant M6): `Command::new("/bin/id")` starts a program
//!   of the system image from its file itself (`GetSlice`: the kernel maps its code in place)
//!   and it runs as this session's user (`uid=1000(test) …`); `Command::new("id")` finds the
//!   same file through `PATH`. Then what that saves: it starts Fude (`fude -c 'read line'`,
//!   which waits on a pipe) and reads the frames the session's job is charged, before the
//!   start and right after it. The kernel has copied what it copies of a program when
//!   `spawn` returns, so the difference must be fewer frames than half the pages of Fude's
//!   file (it prints both numbers); a start that copied the file costs more than all of
//!   them. It needs the session's `job` handle, which `sessiontest` gives it. Last (phase
//!   7.7 Task 6) it starts `chello`, which runs on the shared C library, and
//!   `chello-static`, the same program with the library inside it, each with a full pipe
//!   as its output: the program starts and then waits to print its first line, and the
//!   frames the job is charged meanwhile are printed for both (a measurement: it only fails
//!   if either does not run as it should).
//! - `tmp_start` (phase 7.8 Task 5; Review Focus 4): a copy of `/bin/chello` in `/tmp` with
//!   its execute bit, started with `Command`, runs from a snapshot and prints `chello`'s line;
//!   started five times and waited for, the job's settled frames after equal those before
//!   (each snapshot is this process's and is closed once its child has started; the child's
//!   mappings hold it until it ends). `./stdfs.start` with `current_dir("/tmp")` runs too (a
//!   relative program is looked up from the child's directory, as on Unix). Then what one
//!   running copy costs its starter, printed
//!   (`tmp_start: a started copy costs N frames`: measured as `sys_start`'s `chello`, not
//!   asserted).
//! - `snapshot_shared` (phase 10 stage 4 Task 5; R88): a file of 3 pages with its execute
//!   bit in the home (`kurafsd`'s). Two `GetSnapshot`s, each with a fresh quota of 3 pages:
//!   both hold the file and give its size, and neither quota is charged anything (`kurafsd`
//!   pays for one frozen version of the file, shared by every start).
//! - `snapshot_new_version` (Review Focus 1): such a file's snapshot is held while the file
//!   is written again with other bytes; a new `GetSnapshot` holds the new bytes and charges
//!   its quota nothing, while the held one still holds the old.
//! - `usr_is_there` (Task 5): `/usr/local/bin`, `/usr/local/lib`, `/usr/bin`, `/usr/lib` and
//!   `/applications` are directories; `/usr/bin` is root's, `0o755`, so `File::create` in it
//!   is `PermissionDenied` for this session's user (F1 alone: no uid is special).
//! - `tcc_cost` (phase 7.8 Task 10; spec §6's measurements; pre-flight A15): `tcc -o
//!   /tmp/stdfs.h /sys/share/test/tcc/hello.c`, started in a job of its own below this
//!   process's, must end with 0 and leave a file. While it runs its job's usage is read every
//!   20 ms, and the time it took, the largest frames and kernel bytes read and the size it
//!   wrote are printed (`tcc_cost: N ms, F frames and K kernel bytes at most (sampled every
//!   20 ms), B bytes written`: a measurement, not asserted; the job's report has no peak and
//!   no handle count).
//!
//! With `after` (Review Focus 5 `ramfs_user_limit`), once `filler` has used up `guest`'s
//! quarter: it writes 256 KiB to `/tmp/after` and reads them back (its own quarter is
//! untouched), and removing `guest`'s `/tmp/fill` is `PermissionDenied` (the sticky bit); it
//! prints `wrote after filler`.

#![feature(sumi_ext)]

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::sumi::fs::{FileExt, MetadataExt, PermissionsExt};
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::sumi::process::CommandExt;
use std::os::sumi::startup;
use std::process::{Command, ExitCode, Stdio};

use sumi_abi::{Error, MAP_EXEC, MAP_WRITE, MSG_MAX_HANDLES, VMO_FROZEN_RIGHTS, rights};
use sumi_proto::dir;
use sumi_proto::file::{GetSnapshot, StatReply};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::{BAD_MESSAGE, NO_SPACE, Status, UNSUPPORTED, from_error, kind};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, call, deadline_after, file, handle_close, handle_duplicate, job_create, job_usage, ns,
    quota_create, quota_used, vm, vmo_read, vmo_write,
};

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
    ("set_times_reaches_the_server", set_times_reaches_the_server),
    ("sys_tree", sys_tree),
    ("sys_read_only", sys_read_only),
    ("sys_ids", sys_ids),
    ("sys_slice", sys_slice),
    ("bin_and_sys_bin_agree", bin_and_sys_bin_agree),
    ("tmp_snapshot_rules", tmp_snapshot_rules),
    ("sys_start", sys_start),
    ("tmp_start", tmp_start),
    ("snapshot_shared", snapshot_shared),
    ("snapshot_new_version", snapshot_new_version),
    ("usr_is_there", usr_is_there),
    ("tcc_cost", tcc_cost),
];

/// The file that names `/sys`'s layout, and what it holds (xtask writes it: `image::sys_files`).
const IMAGE_FILE: &str = "/sys/etc/image";
const IMAGE_TEXT: &str = "sumi system image 1\n";
/// How long a request of the raw cases waits for its answer.
const ANSWER_NS: u64 = 5_000_000_000;
const PAGE: u64 = 4096;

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

fn set_times_reaches_the_server() -> Result<(), String> {
    let path = "/tmp/stdfs.times";
    let file = ok(File::create(path), "create /tmp/stdfs.times")?;
    let made = ok(fs::metadata(path), "metadata of the new file")?.mtime_ns();
    let given = 1_000_000_000u64;
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(given);
    let times = std::fs::FileTimes::new().set_modified(when);
    let first = file.set_times(times);
    let at = fs::metadata(path).map(|m| m.mtime_ns());
    let second = file.set_modified_now();
    let now = fs::metadata(path).map(|m| m.mtime_ns());
    drop(file);
    ok(fs::remove_file(path), "remove /tmp/stdfs.times")?;
    ok(first, "set_times")?;
    // Exactly the time given, read back from the server (not only that the call succeeded).
    let at = ok(at, "metadata after set_times")?;
    if at != given * 1_000_000_000 {
        return Err(format!(
            "set_times: the file's time reads {at} ns, wanted {given} s"
        ));
    }
    ok(second, "set_modified_now")?;
    // "Now" is the server's own: not the given time, and not before the file was made.
    let now = ok(now, "metadata after set_modified_now")?;
    if now == at || now < made {
        return Err(format!(
            "set_modified_now: the file's time reads {now} ns (made at {made} ns, was set to {at} ns)"
        ));
    }
    Ok(())
}

/// The names in the directory `path`, sorted.
fn names(path: &str) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in ok(fs::read_dir(path), &format!("read_dir {path}"))? {
        let entry = ok(entry, &format!("an entry of {path}"))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

fn sys_tree() -> Result<(), String> {
    let text = ok(fs::read_to_string(IMAGE_FILE), "read /sys/etc/image")?;
    if text != IMAGE_TEXT {
        return Err(format!("{IMAGE_FILE} holds {text:?}"));
    }
    let meta = ok(fs::metadata(IMAGE_FILE), "metadata of /sys/etc/image")?;
    if !meta.is_file() || meta.len() != IMAGE_TEXT.len() as u64 {
        return Err(format!(
            "{IMAGE_FILE}: a file? {}, {} bytes",
            meta.is_file(),
            meta.len()
        ));
    }
    let top = names("/sys")?;
    if !top.iter().any(|n| n == "bin") || !top.iter().any(|n| n == "etc") {
        return Err(format!("/sys lists {top:?}"));
    }
    for dir in ["/sys/bin", "/bin", "/sys/etc"] {
        if !ok(fs::metadata(dir), dir)?.is_dir() {
            return Err(format!("{dir} is not a directory"));
        }
    }
    let (bin, sys_bin) = (names("/bin")?, names("/sys/bin")?);
    if bin != sys_bin {
        return Err(format!("/bin lists {bin:?}, /sys/bin {sys_bin:?}"));
    }
    // The programs moved here in Task 4 (pre-flight A15 c): Fude, the tools and this program.
    for name in ["fude", "ls", "stdfs"] {
        if !bin.iter().any(|n| n == name) {
            return Err(format!("/bin lists {bin:?}, without {name}"));
        }
    }
    // Phase 7.7 Task 6: the image holds the C library, so `/sys/etc` also has the file musl's
    // run-time linker reads its search path from, and `/sys/lib` the library under its two
    // names, which are one file. Phase 10 stage 4, Task 8 (R93): and the second stage of the
    // service configuration, `services.conf`. KuraFS 6L-3b: and the system manifest, `system`,
    // which names this architecture and data version (the engine checks the rest).
    let arch = std::env::consts::ARCH;
    let config = format!("ld-musl-{arch}.path");
    let config_path = format!("/sys/etc/{config}");
    let linker_name = format!("ld-musl-{arch}.so.1");
    let linker_path = format!("/sys/lib/{linker_name}");
    if names("/sys/etc")? != ["image", config.as_str(), "services.conf", "system"] {
        return Err(format!("/sys/etc lists {:?}", names("/sys/etc")?));
    }
    let manifest = ok(
        fs::read_to_string("/sys/etc/system"),
        "read /sys/etc/system",
    )?;
    if !manifest.starts_with(&format!("sumi system manifest 2\narch {arch}\n"))
        || !manifest.ends_with("\ndata 00000001\n")
    {
        return Err(format!("/sys/etc/system holds {manifest:?}"));
    }
    let path = ok(fs::read_to_string(&config_path), &config_path)?;
    if path != "/sys/lib\n/usr/local/lib\n/usr/lib\n" {
        return Err(format!("{config_path} holds {path:?}"));
    }
    let lib = names("/sys/lib")?;
    for name in [
        "libc.so",
        linker_name.as_str(),
        "Scrt1.o",
        "crt1.o",
        "crti.o",
        "crtn.o",
    ] {
        if !lib.iter().any(|n| n == name) {
            return Err(format!("/sys/lib lists {lib:?}, without {name}"));
        }
    }
    let (so, linker) = (
        ok(fs::metadata("/sys/lib/libc.so"), "/sys/lib/libc.so")?,
        ok(fs::metadata(&linker_path), &linker_path)?,
    );
    if so.len() == 0 || so.len() != linker.len() {
        return Err(format!(
            "/sys/lib/libc.so has {} bytes, {linker_path} {}",
            so.len(),
            linker.len()
        ));
    }
    // Phase 7.8 Task 10: the compiler and what it reads. The C library's headers, musl's and
    // `sumi-posix`'s own; TCC's folder (`{B}`): its run-time library and its headers.
    for file in [
        "/sys/include/stdio.h",
        "/sys/include/sumi/interrupt.h",
        "/sys/lib/tcc/include/tccdefs.h",
        "/sys/lib/tcc/libtcc1.a",
    ] {
        let meta = ok(fs::metadata(file), file)?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(format!(
                "{file}: a file? {}, {} bytes",
                meta.is_file(),
                meta.len()
            ));
        }
    }
    // `cc` is a second name of `tcc` (ruling 78-D11): the same bytes. On Kura (phase 10 stage
    // 4, ruling R92) xtask writes it as a file of its own, as Kura has no links yet: one
    // service, two file ids.
    let (cc, tcc) = (stat_raw("/bin/cc")?, stat_raw("/bin/tcc")?);
    if cc.service_id != tcc.service_id
        || cc.file_id == tcc.file_id
        || tcc.file_id == 0
        || cc.size != tcc.size
    {
        return Err(format!(
            "/bin/cc is {:?} of {} bytes, /bin/tcc {:?} of {}",
            (cc.service_id, cc.file_id),
            cc.size,
            (tcc.service_id, tcc.file_id),
            tcc.size
        ));
    }
    if ok(fs::read("/bin/cc"), "read /bin/cc")? != ok(fs::read("/bin/tcc"), "read /bin/tcc")? {
        return Err("/bin/cc and /bin/tcc hold other bytes".into());
    }
    Ok(())
}

fn sys_read_only() -> Result<(), String> {
    for path in ["/sys/x", "/bin/x", "/sys/etc/x", "/sys/bin/x"] {
        fails_with(
            File::create(path),
            ErrorKind::PermissionDenied,
            &format!("create {path}"),
        )?;
        fails_with(fs::metadata(path), ErrorKind::NotFound, path)?;
    }
    fails_with(
        OpenOptions::new().write(true).open(IMAGE_FILE),
        ErrorKind::PermissionDenied,
        "open /sys/etc/image to write",
    )?;
    fails_with(
        OpenOptions::new().append(true).open(IMAGE_FILE),
        ErrorKind::PermissionDenied,
        "open /sys/etc/image to append",
    )?;
    if fs::create_dir("/sys/d").is_ok() || fs::create_dir("/bin/d").is_ok() {
        return Err("made a directory in the image".into());
    }
    if fs::remove_file(IMAGE_FILE).is_ok() {
        return Err("removed /sys/etc/image".into());
    }
    if fs::rename(IMAGE_FILE, "/sys/etc/image2").is_ok() {
        return Err("renamed /sys/etc/image".into());
    }
    let text = ok(fs::read_to_string(IMAGE_FILE), "read /sys/etc/image again")?;
    if text != IMAGE_TEXT {
        return Err(format!("{IMAGE_FILE} now holds {text:?}"));
    }
    Ok(())
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

fn named(what: &str) -> impl Fn(Status) -> String + '_ {
    move |s| format!("{what}: {}", StatusName(s))
}

/// A connection to `path`, through a new connection to this process's view, and its kind.
fn open_raw(path: &str) -> Result<(Handle, u32), String> {
    let view = ns::root().ok_or("no namespace")?;
    let opened = ns::open(view, path, 0, deadline_after(ANSWER_NS));
    close(&[view]);
    opened.map_err(named(path))
}

/// What a `Stat` on a new connection to `path` answers.
fn stat_raw(path: &str) -> Result<StatReply, String> {
    let (conn, _) = open_raw(path)?;
    let stat = file::stat_full(conn, deadline_after(ANSWER_NS));
    close(&[conn]);
    stat.map_err(named(&format!("stat {path}")))
}

fn sys_ids() -> Result<(), String> {
    let pair = |st: &StatReply| (st.service_id, st.file_id);
    let (a, b) = (stat_raw(IMAGE_FILE)?, stat_raw(IMAGE_FILE)?);
    if a.service_id == 0 || a.file_id == 0 {
        return Err(format!("{IMAGE_FILE} is {:?}", pair(&a)));
    }
    if pair(&a) != pair(&b) {
        return Err(format!(
            "two opens of one file: {:?} and {:?}",
            pair(&a),
            pair(&b)
        ));
    }
    if (a.kind, a.size, a.mode) != (kind::FILE, IMAGE_TEXT.len() as u64, 0o644) {
        return Err(format!(
            "{IMAGE_FILE}: kind {}, {} bytes, mode {:o}",
            a.kind, a.size, a.mode
        ));
    }
    let etc = stat_raw("/sys/etc")?;
    if etc.kind != kind::DIR || etc.service_id != a.service_id || etc.file_id == a.file_id {
        return Err(format!(
            "/sys/etc: kind {}, {:?}; the file is {:?}",
            etc.kind,
            pair(&etc),
            pair(&a)
        ));
    }
    // One directory by two ways: `/bin` is the image's `bin`.
    let (bin, sys_bin, sys) = (stat_raw("/bin")?, stat_raw("/sys/bin")?, stat_raw("/sys")?);
    if pair(&bin) != pair(&sys_bin) || bin.kind != kind::DIR {
        return Err(format!(
            "/bin is {:?}, /sys/bin {:?}",
            pair(&bin),
            pair(&sys_bin)
        ));
    }
    let image = [&a, &etc, &bin, &sys];
    for (i, x) in image.iter().enumerate() {
        for y in &image[i + 1..] {
            if pair(x) == pair(y) {
                return Err(format!("two nodes of the image are both {:?}", pair(x)));
            }
        }
    }
    // Other servers, other ids: a file of `/tmp` (`ramfsd`) and one of `/boot` (`init`).
    ok(fs::write("/tmp/stdfs.ids", b"x"), "write /tmp/stdfs.ids")?;
    let tmp = stat_raw("/tmp/stdfs.ids");
    ok(fs::remove_file("/tmp/stdfs.ids"), "remove /tmp/stdfs.ids")?;
    let (tmp, boot) = (tmp?, stat_raw("/boot/etc/console.conf")?);
    let services = [a.service_id, tmp.service_id, boot.service_id];
    if services.contains(&0)
        || services[0] == services[1]
        || services[0] == services[2]
        || services[1] == services[2]
        || tmp.file_id == 0
        || boot.file_id == 0
    {
        return Err(format!(
            "the image {:?}, /tmp {:?}, /boot {:?}",
            pair(&a),
            pair(&tmp),
            pair(&boot)
        ));
    }
    Ok(())
}

fn sys_slice() -> Result<(), String> {
    let kernel = |what: &'static str| move |e: Error| format!("{what}: {e:?}");
    let denied = Err(Error::AccessDenied);
    let (conn, _) = open_raw(IMAGE_FILE)?;
    let checked = (|| {
        let got = file::get_slice(conn, deadline_after(ANSWER_NS)).map_err(named("GetSlice"))?;
        let (Some(slice), size) = got else {
            return Err("GetSlice gave no object".to_string());
        };
        let checked = (|| {
            if size != IMAGE_TEXT.len() as u64 {
                return Err(format!("GetSlice says {size} bytes"));
            }
            // An object of exactly one page: its last byte reads, the next does not.
            let mut byte = [0u8; 1];
            vmo_read(slice, PAGE - 1, &mut byte).map_err(kernel("the page's last byte"))?;
            if vmo_read(slice, PAGE, &mut byte).is_ok() {
                return Err("the object is longer than a page".into());
            }
            // Never writable, by a mapping or a write.
            if vm::map_anywhere(slice, PAGE, MAP_WRITE).map(|_| ()) != denied {
                return Err("a writable mapping was not refused".into());
            }
            if vmo_write(slice, 0, b"x") != denied {
                return Err("vmo_write was not refused".into());
            }
            // Read-only it reads the file, then zeros to the page's end.
            let at = vm::map_anywhere(slice, PAGE, 0).map_err(kernel("map read-only"))?;
            // SAFETY: one page of the object is mapped readable at `at` until `unmap` below,
            // and nothing can write the image.
            let page = unsafe { core::slice::from_raw_parts(at as *const u8, PAGE as usize) };
            let same = page[..IMAGE_TEXT.len()] == *IMAGE_TEXT.as_bytes()
                && page[IMAGE_TEXT.len()..].iter().all(|&b| b == 0);
            vm::unmap(at, PAGE).map_err(kernel("unmap"))?;
            if !same {
                return Err("the mapped page is not the file and zeros".into());
            }
            // And executable: what a program maps a library's code with.
            let at = vm::map_anywhere(slice, PAGE, MAP_EXEC).map_err(kernel("map executable"))?;
            vm::unmap(at, PAGE).map_err(kernel("unmap"))?;
            Ok(())
        })();
        close(&[slice]);
        checked?;
        // Asked again and again, every handle kept: all answered, each the file (one frozen
        // version of it, which `kurafsd` holds and answers duplicates of).
        let mut kept = Vec::new();
        let mut asked = Ok(());
        for i in 0..300 {
            match file::get_slice(conn, deadline_after(ANSWER_NS)) {
                Ok((Some(slice), size)) => {
                    kept.push(slice);
                    if size != IMAGE_TEXT.len() as u64 {
                        asked = Err(format!("GetSlice {i} says {size} bytes"));
                    }
                }
                Ok((None, _)) => asked = Err(format!("GetSlice {i} gave no object")),
                Err(s) => asked = Err(format!("GetSlice {i}: {}", StatusName(s))),
            }
            if asked.is_err() {
                break;
            }
        }
        close(&kept);
        asked
    })();
    close(&[conn]);
    checked?;
    // Servers that do not share their files, and a directory of the one that does.
    ok(
        fs::write("/tmp/stdfs.slice", b"x"),
        "write /tmp/stdfs.slice",
    )?;
    let mut refused = Ok(());
    for path in ["/boot/etc/console.conf", "/tmp/stdfs.slice", "/sys/etc"] {
        let Ok((conn, _)) = open_raw(path) else {
            refused = Err(format!("cannot open {path}"));
            break;
        };
        let got = file::get_slice(conn, deadline_after(ANSWER_NS));
        close(&[conn]);
        match got {
            Err(UNSUPPORTED) => {}
            Ok((slice, _)) => {
                close(slice.as_slice());
                refused = Err(format!("GetSlice on {path} gave an object"));
            }
            Err(s) => refused = Err(format!("GetSlice on {path}: {}", StatusName(s))),
        }
    }
    ok(
        fs::remove_file("/tmp/stdfs.slice"),
        "remove /tmp/stdfs.slice",
    )?;
    refused
}

/// The size a `GetSlice` on a new connection to `path` answers (its object closed).
fn slice_size(path: &str) -> Result<u64, String> {
    let (conn, _) = open_raw(path)?;
    let got = file::get_slice(conn, deadline_after(ANSWER_NS));
    close(&[conn]);
    match got.map_err(named(&format!("GetSlice {path}")))? {
        (Some(slice), size) => {
            close(&[slice]);
            Ok(size)
        }
        (None, _) => Err(format!("GetSlice {path} gave no object")),
    }
}

/// Review Focus 2 (invariant P8): one file under two names, `/bin/ls` and `/sys/bin/ls`. One
/// `(service_id, file_id)`, and a slice of each the same size, the file's.
fn bin_and_sys_bin_agree() -> Result<(), String> {
    let pair = |st: &StatReply| (st.service_id, st.file_id);
    let (bin, sys_bin) = (stat_raw("/bin/ls")?, stat_raw("/sys/bin/ls")?);
    if pair(&bin) != pair(&sys_bin) || bin.file_id == 0 || bin.service_id == 0 {
        return Err(format!(
            "/bin/ls is {:?}, /sys/bin/ls {:?}: not one file",
            pair(&bin),
            pair(&sys_bin)
        ));
    }
    if bin.kind != kind::FILE || bin.size == 0 {
        return Err(format!("/bin/ls: kind {}, {} bytes", bin.kind, bin.size));
    }
    let (a, b) = (slice_size("/bin/ls")?, slice_size("/sys/bin/ls")?);
    if a != b || a != bin.size {
        return Err(format!(
            "a slice of /bin/ls has {a} bytes, of /sys/bin/ls {b}; the file {}",
            bin.size
        ));
    }
    Ok(())
}

/// What `GetSlice` or `GetVmo` (`what`) answered for a file of `/tmp`: only `UNSUPPORTED`
/// passes.
fn no_object(what: &str, got: Result<Option<Handle>, Status>) -> Result<(), String> {
    match got {
        Err(UNSUPPORTED) => Ok(()),
        Ok(object) => {
            close(object.as_slice());
            Err(format!("{what} on a file of /tmp gave an object"))
        }
        Err(s) => Err(format!("{what} on a file of /tmp: {}", StatusName(s))),
    }
}

/// The pages a file of `len` bytes fills (one at least: what a quota for it holds).
fn pages_of(len: u64) -> u64 {
    len.div_ceil(PAGE).max(1)
}

/// A quota of `pages` and a read-only duplicate of it, to watch what it is charged after the
/// quota itself is given away.
fn watched_quota(pages: u64) -> Result<(Handle, Handle), String> {
    let quota = quota_create(pages).map_err(|e| format!("quota_create: {e:?}"))?;
    match handle_duplicate(quota, rights::READ) {
        Ok(watch) => Ok((quota, watch)),
        Err(e) => {
            close(&[quota]);
            Err(format!("a duplicate of the quota: {e:?}"))
        }
    }
}

/// `GetSnapshot` of `path` against a quota of `pages`: what it answered, and the pages the
/// quota is charged right after the answer.
fn snapshot_of(
    path: &str,
    pages: u64,
) -> Result<(Result<(Option<Handle>, u64), Status>, u64), String> {
    let (quota, watch) = watched_quota(pages)?;
    let got = open_raw(path).map(|(conn, _)| {
        let got = file::get_snapshot(conn, quota, deadline_after(ANSWER_NS));
        close(&[conn]);
        got
    });
    if got.is_err() {
        close(&[quota]);
    }
    let used = quota_used(watch).map_err(|e| format!("quota_used: {e:?}"));
    close(&[watch]);
    match (got, used) {
        (Ok(got), Ok(used)) => Ok((got, used)),
        (Ok(got), Err(why)) => {
            if let Ok((object, _)) = got {
                close(object.as_slice());
            }
            Err(why)
        }
        (Err(why), _) => Err(why),
    }
}

/// `Command` on `path` must fail with `kind` (its child, if one started, is waited for).
fn start_fails(path: &str, kind: ErrorKind) -> Result<(), String> {
    match Command::new(path).arg("x").stdout(Stdio::null()).spawn() {
        Ok(mut child) => {
            let _ = child.wait();
            Err(format!("{path} started"))
        }
        Err(e) if e.kind() == kind => Ok(()),
        Err(e) => Err(format!(
            "starting {path}: {e} ({:?}), wanted {kind:?}",
            e.kind()
        )),
    }
}

/// The snapshot `object` of a file holding `bytes`: of exactly `VMO_FROZEN_RIGHTS`, never
/// written, whole pages holding the bytes and zeros after them.
fn check_snapshot(object: Handle, bytes: &[u8]) -> Result<(), String> {
    let kernel = |what: &'static str| move |e: Error| format!("{what}: {e:?}");
    let denied = Err(Error::AccessDenied);
    // Exactly its rights: all of them together duplicate, and no other one alone does.
    let all = handle_duplicate(object, VMO_FROZEN_RIGHTS).map_err(kernel("its rights"))?;
    close(&[all]);
    for bit in (0..32)
        .map(|i| 1u32 << i)
        .filter(|b| b & VMO_FROZEN_RIGHTS == 0)
    {
        if let Ok(extra) = handle_duplicate(object, bit) {
            close(&[extra]);
            return Err(format!("the snapshot has the right {bit:#x} too"));
        }
    }
    let len = pages_of(bytes.len() as u64) * PAGE;
    // Whole pages: the last byte reads, the next does not.
    let mut byte = [0u8; 1];
    vmo_read(object, len - 1, &mut byte).map_err(kernel("its last byte"))?;
    if vmo_read(object, len, &mut byte).is_ok() {
        return Err(format!("the snapshot is longer than {len} bytes"));
    }
    if vmo_write(object, 0, b"x") != denied {
        return Err("vmo_write on the snapshot was not refused".into());
    }
    if vm::map_anywhere(object, len, MAP_WRITE).is_ok() {
        return Err("a writable mapping of the snapshot was not refused".into());
    }
    let at = vm::map_anywhere(object, len, 0).map_err(kernel("map the snapshot read-only"))?;
    // SAFETY: `len` bytes of the object are mapped readable at `at` until `unmap` below, and
    // nobody can write a frozen object.
    let pages = unsafe { core::slice::from_raw_parts(at as *const u8, len as usize) };
    let held = pages[..bytes.len()] == *bytes;
    let zeros = pages[bytes.len()..].iter().all(|&b| b == 0);
    vm::unmap(at, len).map_err(kernel("unmap"))?;
    match (held, zeros) {
        (true, true) => Ok(()),
        (false, _) => Err("the snapshot does not hold the file".into()),
        (true, false) => Err("the snapshot's last page is not zeros after the file".into()),
    }
}

fn tmp_snapshot_rules() -> Result<(), String> {
    const COPY: &str = "/tmp/stdfs.prog";
    const FIVE: &str = "/tmp/stdfs.five";
    const EMPTY: &str = "/tmp/stdfs.empty";
    // A real program, where the session may write.
    let program = ok(fs::read("/bin/chello"), "read /bin/chello")?;
    ok(fs::write(COPY, &program), "write the copy")?;
    ok(fs::write(FIVE, b"hello"), "write the five bytes")?;
    ok(fs::write(EMPTY, b""), "write the empty file")?;
    let job = startup::take("job").ok_or("no job handle")?;
    let checked = snapshot_rules(&program, Handle(job.as_raw_handle()), COPY, FIVE, EMPTY);
    for path in [COPY, FIVE, EMPTY] {
        ok(fs::remove_file(path), &format!("remove {path}"))?;
    }
    checked
}

fn snapshot_rules(
    program: &[u8],
    job: Handle,
    copy: &str,
    five: &str,
    empty: &str,
) -> Result<(), String> {
    let mode = |path: &str, mode: u32| {
        ok(
            fs::set_permissions(path, fs::Permissions::from_mode(mode)),
            &format!("chmod {mode:o} {path}"),
        )
    };
    let pages = pages_of(program.len() as u64);
    // Without the execute bit: no snapshot, nothing charged, no start.
    mode(copy, 0o644)?;
    match snapshot_of(copy, pages)? {
        (Err(s), 0) if s == from_error(Error::AccessDenied) => {}
        (Ok((object, _)), _) => {
            close(object.as_slice());
            return Err("GetSnapshot without the execute bit gave a snapshot".into());
        }
        (Err(s), used) => {
            return Err(format!(
                "GetSnapshot without the execute bit: {} ({used} pages charged)",
                StatusName(s)
            ));
        }
    }
    start_fails(copy, ErrorKind::PermissionDenied)?;
    // With it.
    mode(copy, 0o755)?;
    let (conn, _) = open_raw(copy)?;
    let slice = file::get_slice(conn, deadline_after(ANSWER_NS)).map(|(slice, _)| slice);
    // A quota that would pay for the whole copy (given away whatever the answer).
    let vmo = quota_create(pages)
        .map_err(|e| format!("quota: {e:?}"))
        .map(|quota| {
            file::get_vmo(conn, quota, deadline_after(ANSWER_NS)).map(|(vmo, _)| Some(vmo))
        });
    close(&[conn]);
    no_object("GetSlice", slice)?;
    no_object("GetVmo", vmo?)?;
    let (quota, watch) = watched_quota(pages)?;
    let got = open_raw(copy).map(|(conn, _)| {
        let got = file::get_snapshot(conn, quota, deadline_after(ANSWER_NS));
        close(&[conn]);
        got
    });
    if got.is_err() {
        close(&[quota]);
    }
    let checked = (|| {
        let (object, size) = match got? {
            Ok((Some(object), size)) => (object, size),
            Ok((None, size)) => return Err(format!("GetSnapshot gave no object ({size} bytes)")),
            Err(s) => return Err(format!("GetSnapshot with the bit: {}", StatusName(s))),
        };
        let checked = (|| {
            if size != program.len() as u64 {
                return Err(format!(
                    "GetSnapshot says {size} bytes of {}",
                    program.len()
                ));
            }
            check_snapshot(object, program)?;
            let used = quota_used(watch).map_err(|e| format!("quota_used: {e:?}"))?;
            if used != pages {
                return Err(format!("the quota is charged {used} pages, not {pages}"));
            }
            Ok(())
        })();
        close(&[object]);
        checked?;
        let used = quota_used(watch).map_err(|e| format!("quota_used: {e:?}"))?;
        if used != 0 {
            return Err(format!(
                "the quota is charged {used} pages after the snapshot's end"
            ));
        }
        Ok(())
    })();
    close(&[watch]);
    checked?;
    // A quota one page too small: no room, nothing charged.
    match snapshot_of(copy, pages - 1)? {
        (Err(NO_SPACE), 0) => {}
        (Ok((object, _)), _) => {
            close(object.as_slice());
            return Err("GetSnapshot with a quota a page too small gave a snapshot".into());
        }
        (Err(s), used) => {
            return Err(format!(
                "GetSnapshot with a quota a page too small: {} ({used} pages charged)",
                StatusName(s)
            ));
        }
    }
    snapshot_refusals(copy, pages)?;
    // Review Focus 3: a file with the bit that is no program. Five bytes: one page of them,
    // then zeros; refused at the start, and nothing it took is kept.
    mode(five, 0o755)?;
    match snapshot_of(five, 1)? {
        (Ok((Some(object), 5)), 1) => {
            let checked = check_snapshot(object, b"hello");
            close(&[object]);
            checked?;
        }
        (Ok((object, size)), used) => {
            close(object.as_slice());
            return Err(format!(
                "five bytes gave {size} bytes, {used} pages charged"
            ));
        }
        (Err(s), _) => return Err(format!("GetSnapshot of five bytes: {}", StatusName(s))),
    }
    // Once to warm up (this process's own heap may grow at a first failure), then measured.
    start_fails(five, ErrorKind::InvalidInput)?;
    let before = settled_frames(job)?;
    start_fails(five, ErrorKind::InvalidInput)?;
    let after = settled_frames(job)?;
    if after != before {
        return Err(format!(
            "a refused start of five bytes left the job at {after} frames, not {before}"
        ));
    }
    // An empty file with the bit: no object at all.
    mode(empty, 0o755)?;
    match snapshot_of(empty, 1)? {
        (Ok((None, 0)), 0) => {}
        (Ok((object, size)), used) => {
            close(object.as_slice());
            return Err(format!(
                "an empty file gave {size} bytes, {used} pages charged"
            ));
        }
        (Err(s), _) => return Err(format!("GetSnapshot of an empty file: {}", StatusName(s))),
    }
    start_fails(empty, ErrorKind::InvalidInput)
}

/// Two refusals of `GetSnapshot` that `file::get_snapshot` never asks for (Task 5's review,
/// m4), on `copy` (a program with its execute bit, `pages` long): the request with no handle
/// and with two quotas is `BAD_MESSAGE`, neither quota charged; and on a connection that may
/// not read (the file `0o300`, opened to write: execute and write, no read) it is
/// `ACCESS_DENIED` though the asker has the bit, nothing charged. The mode is `0o755` again
/// after.
fn snapshot_refusals(copy: &str, pages: u64) -> Result<(), String> {
    let (conn, _) = open_raw(copy)?;
    let counts = (|| {
        match raw_snapshot(conn, &[])? {
            (BAD_MESSAGE, 0) => {}
            (s, n) => {
                return Err(format!(
                    "GetSnapshot with no quota: {} and {n} handles",
                    StatusName(s)
                ));
            }
        }
        let (a, watch_a) = watched_quota(pages)?;
        let (b, watch_b) = match watched_quota(pages) {
            Ok(q) => q,
            Err(e) => {
                close(&[a, watch_a]);
                return Err(e);
            }
        };
        // Both quotas go with the request (closed by the server, or here if it never left).
        let sent = raw_snapshot(conn, &[a, b]);
        let used = (quota_used(watch_a), quota_used(watch_b));
        close(&[watch_a, watch_b]);
        match (sent?, used) {
            ((BAD_MESSAGE, 0), (Ok(0), Ok(0))) => Ok(()),
            ((s, n), used) => Err(format!(
                "GetSnapshot with two quotas: {} and {n} handles, {used:?} pages charged",
                StatusName(s)
            )),
        }
    })();
    close(&[conn]);
    counts?;
    let set = |mode: u32| {
        ok(
            fs::set_permissions(copy, fs::Permissions::from_mode(mode)),
            &format!("chmod {mode:o} {copy}"),
        )
    };
    set(0o300)?;
    let refused = (|| {
        let view = ns::root().ok_or("no namespace")?;
        let opened = ns::open(view, copy, dir::WRITE, deadline_after(ANSWER_NS));
        close(&[view]);
        let (conn, _) = opened.map_err(named(copy))?;
        let (quota, watch) = match watched_quota(pages) {
            Ok(q) => q,
            Err(e) => {
                close(&[conn]);
                return Err(e);
            }
        };
        let got = file::get_snapshot(conn, quota, deadline_after(ANSWER_NS));
        close(&[conn]);
        let used = quota_used(watch);
        close(&[watch]);
        match (got, used) {
            (Err(s), Ok(0)) if s == from_error(Error::AccessDenied) => Ok(()),
            (Ok((object, _)), _) => {
                close(object.as_slice());
                Err("GetSnapshot on a connection that may not read gave a snapshot".into())
            }
            (Err(s), used) => Err(format!(
                "GetSnapshot on a connection that may not read: {} ({used:?} pages charged)",
                StatusName(s)
            )),
        }
    })();
    set(0o755)?;
    refused
}

/// `GetSnapshot` on `conn` with `handles` as they are, which go with the request: the reply's
/// status and how many handles it carried (closed).
fn raw_snapshot(conn: Handle, handles: &[Handle]) -> Result<(Status, u32), String> {
    let mut request = [0u8; HEADER_LEN + 16];
    let n = GetSnapshot
        .encode(&mut request)
        .map_err(|s| format!("GetSnapshot: {}", StatusName(s)))?;
    let mut reply = [0u8; HEADER_LEN + 8];
    let mut got = [Handle(0); MSG_MAX_HANDLES];
    let info = match call(
        conn,
        &mut request[..n],
        handles,
        &mut reply,
        &mut got,
        deadline_after(ANSWER_NS),
    ) {
        Ok(info) => info,
        Err(e) => {
            // Not sent: the handles are still this process's.
            close(handles);
            return Err(format!("GetSnapshot: {e:?}"));
        }
    };
    let count = info.handles.min(MSG_MAX_HANDLES as u32);
    close(&got[..count as usize]);
    let header = Header::decode(&reply).map_err(|s| format!("reply: {}", StatusName(s)))?;
    Ok((header.status, count))
}

/// After `filler`: `test`'s own quarter is untouched by `guest`'s.
fn after() -> Result<(), String> {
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

/// The frames the session's job (`job`) is charged, read once the number stands still (a
/// program that has just ended is taken apart a moment after its starter hears of it).
fn settled_frames(job: Handle) -> Result<u64, String> {
    let read = || job_usage(job).map(|u| u.frames);
    let mut last = read().map_err(|e| format!("job_usage: {e:?}"))?;
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let now = read().map_err(|e| format!("job_usage: {e:?}"))?;
        if now == last {
            return Ok(now);
        }
        last = now;
    }
    Err(format!("the job's frames never stood still (last {last})"))
}

/// The largest program of the system image.
const FUDE: &str = "/bin/fude";

fn sys_start() -> Result<(), String> {
    // What `id` prints for this session's user, to its first space.
    let me = format!("uid={TEST_UID}(test) ");
    let run = |program: &str| -> Result<(), String> {
        let out = ok(
            Command::new(program).stdin(Stdio::null()).output(),
            &format!("starting {program}"),
        )?;
        let said = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() || !said.starts_with(&me) {
            return Err(format!(
                "{program}: {} and said {said:?} ({:?} on stderr)",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(())
    };
    // A file of the system image, by its path and through `PATH`.
    run("/bin/id")?;
    run("id")?;
    // What sharing saves. The kernel has mapped a program whole when `spawn` returns, and
    // every page it copied is charged to the job by then: a Fude that waits for a line
    // must have cost fewer frames than half its file's pages (nine in ten are code and
    // read-only data), which a start that copied the file could not.
    let job = startup::take("job").ok_or("no job handle")?;
    let job = Handle(job.as_raw_handle());
    let file_pages = ok(fs::metadata(FUDE), "the size of fude")?
        .len()
        .div_ceil(PAGE);
    let before = settled_frames(job)?;
    let mut command = Command::new(FUDE);
    if let Some(job) = startup::take("job") {
        command.handle("job", job);
    }
    let mut child = ok(
        command
            .args(["-c", "read line"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn(),
        "starting fude",
    )?;
    let with = job_usage(job).map(|u| u.frames);
    let running = child.try_wait();
    // Its input ends: `read` fails and the shell ends.
    drop(child.stdin.take());
    let status = ok(child.wait(), "waiting for fude")?;
    let with = with.map_err(|e| format!("job_usage: {e:?}"))?;
    if ok(running, "asking for fude's end")?.is_some() {
        return Err(format!(
            "fude had ended before the job's frames were read ({status})"
        ));
    }
    let cost = with.saturating_sub(before);
    println!("sys_start: a started fude costs {cost} frames; its file has {file_pages} pages");
    if cost == 0 || cost * 2 >= file_pages {
        return Err(format!(
            "a started fude costs {cost} frames and its file has {file_pages} pages: \
             its code is not shared"
        ));
    }
    // A C program on the shared C library beside the same program with the library inside
    // it (phase 7.7 Task 6): what each costs once it has started and waits.
    let shared = started_c_cost(job, "/bin/chello")?;
    let own = started_c_cost(job, "/bin/chello-static")?;
    println!("sys_start: a started chello costs {shared} frames on libc.so, {own} with its own");
    if shared == 0 || own == 0 {
        return Err(format!(
            "a started chello costs {shared} frames on libc.so and {own} with its own"
        ));
    }
    Ok(())
}

/// What `chello one` prints first.
const CHELLO_SAID: &[u8] = b"chello  argc 2 argv[1] one tls 9\n";

/// A copy of `/bin/chello` in `/tmp` with its execute bit (Review Focus 4): it runs from a
/// snapshot; five starts leave the job as it was; what one running copy costs is printed.
fn tmp_start() -> Result<(), String> {
    const COPY: &str = "/tmp/stdfs.start";
    let program = ok(fs::read("/bin/chello"), "read /bin/chello")?;
    ok(fs::write(COPY, &program), "write the copy")?;
    let checked = (|| {
        ok(
            fs::set_permissions(COPY, fs::Permissions::from_mode(0o755)),
            "make the copy executable",
        )?;
        let job = startup::take("job").ok_or("no job handle")?;
        let job = Handle(job.as_raw_handle());
        let run = || -> Result<(), String> {
            let out = ok(
                Command::new(COPY).arg("one").stdin(Stdio::null()).output(),
                &format!("starting {COPY}"),
            )?;
            if out.status.code() != Some(3) || out.stdout != CHELLO_SAID {
                return Err(format!(
                    "{COPY}: {} and printed {:?} ({:?} on stderr)",
                    out.status,
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            Ok(())
        };
        // The first start also warms this process up (its heap, its pipes).
        run()?;
        let before = settled_frames(job)?;
        for _ in 0..5 {
            run()?;
        }
        let after = settled_frames(job)?;
        if after != before {
            return Err(format!(
                "five starts of {COPY} left the job at {after} frames, not {before}"
            ));
        }
        // A relative program is looked up from the child's working directory, as on Unix
        // (Fude runs `./prog` after `cd` with the directory set on the command only).
        let out = ok(
            Command::new("./stdfs.start")
                .arg("one")
                .current_dir("/tmp")
                .stdin(Stdio::null())
                .output(),
            "starting ./stdfs.start from /tmp",
        )?;
        if out.status.code() != Some(3) || out.stdout != CHELLO_SAID {
            return Err(format!("./stdfs.start from /tmp: {}", out.status));
        }
        let cost = started_c_cost(job, COPY)?;
        println!("tmp_start: a started copy costs {cost} frames");
        Ok(())
    })();
    let _ = fs::remove_file("/tmp/c.out");
    ok(fs::remove_file(COPY), "remove the copy")?;
    checked
}

/// Writes `bytes` to `path` and gives it the execute bit.
fn write_program(path: &str, bytes: &[u8]) -> Result<(), String> {
    ok(fs::write(path, bytes), &format!("write {path}"))?;
    ok(
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)),
        &format!("chmod 755 {path}"),
    )
}

/// `GetSnapshot` of `path` with a fresh quota of `pages` that must be charged nothing: the
/// object (kept), which must hold `bytes`.
fn shared_snapshot(path: &str, pages: u64, bytes: &[u8], which: &str) -> Result<Handle, String> {
    let (object, size) = match snapshot_of(path, pages)? {
        (Ok((Some(object), size)), 0) => (object, size),
        (Ok((object, size)), used) => {
            close(object.as_slice());
            return Err(format!(
                "{which} snapshot: {size} bytes, its quota charged {used} pages, not 0"
            ));
        }
        (Err(s), used) => {
            return Err(format!(
                "{which} snapshot: {} ({used} pages charged)",
                StatusName(s)
            ));
        }
    };
    let checked = if size != bytes.len() as u64 {
        Err(format!(
            "{which} snapshot says {size} bytes of {}",
            bytes.len()
        ))
    } else {
        check_snapshot(object, bytes).map_err(|why| format!("{which} snapshot: {why}"))
    };
    match checked {
        Ok(()) => Ok(object),
        Err(why) => {
            close(&[object]);
            Err(why)
        }
    }
}

/// R88: one frozen version of a file in a home, paid for by `kurafsd`, shared by every start.
fn snapshot_shared() -> Result<(), String> {
    const FILE: &str = "/home/test/stdfs.shared";
    let bytes = pattern(3 * PAGE as usize, 5);
    write_program(FILE, &bytes)?;
    let checked = (|| {
        let first = shared_snapshot(FILE, 3, &bytes, "the first")?;
        let second = shared_snapshot(FILE, 3, &bytes, "the second");
        close(&[first]);
        close(&[second?]);
        Ok(())
    })();
    ok(fs::remove_file(FILE), &format!("remove {FILE}"))?;
    checked
}

/// Review Focus 1: a version held while its file is written again keeps the old bytes; the
/// next snapshot is the new version, paid for by `kurafsd` too.
fn snapshot_new_version() -> Result<(), String> {
    const FILE: &str = "/home/test/stdfs.version";
    let old = pattern(3 * PAGE as usize, 9);
    let new = pattern(3 * PAGE as usize, 77);
    write_program(FILE, &old)?;
    let checked = (|| {
        let held = shared_snapshot(FILE, 3, &old, "the first")?;
        let checked = (|| {
            ok(fs::write(FILE, &new), "write the file again")?;
            let next = shared_snapshot(FILE, 3, &new, "the new")?;
            close(&[next]);
            check_snapshot(held, &old).map_err(|why| format!("the held snapshot: {why}"))
        })();
        close(&[held]);
        checked
    })();
    ok(fs::remove_file(FILE), &format!("remove {FILE}"))?;
    checked
}

/// Task 5: `/usr`'s directories and `/applications` are there, and `/usr/bin` takes no file
/// from a plain user (F1: root's, `0o755`).
fn usr_is_there() -> Result<(), String> {
    for dir in [
        "/usr/local/bin",
        "/usr/local/lib",
        "/usr/bin",
        "/usr/lib",
        "/applications",
    ] {
        let m = ok(fs::metadata(dir), &format!("metadata of {dir}"))?;
        if !m.is_dir() {
            return Err(format!("{dir} is no directory"));
        }
    }
    let bin = ok(fs::metadata("/usr/bin"), "metadata of /usr/bin")?;
    if (bin.uid(), bin.gid(), bin.mode()) != (0, 0, 0o755) {
        return Err(format!(
            "/usr/bin: uid {}, gid {}, mode {:o}",
            bin.uid(),
            bin.gid(),
            bin.mode()
        ));
    }
    fails_with(
        File::create("/usr/bin/stdfs.x"),
        ErrorKind::PermissionDenied,
        "File::create(/usr/bin/stdfs.x)",
    )
}

/// The frames `program one` (`chello`, linked either way) costs the job `job` once it has
/// started and waits. Its output is a pipe that is already full, so its first line, which
/// musl writes at once (a stream is line-buffered until its first write finds it is no
/// terminal), cannot be written: the program waits there, in `main`, with its start behind
/// it (for a dynamic one, `libc.so`'s start and musl's linker too) and none of its own work
/// done. The job's frames are read once they have stood still for some 400 ms. The
/// pipe is then read, the program does its work and ends with its code 3, and what it
/// printed is checked.
fn started_c_cost(job: Handle, program: &str) -> Result<u64, String> {
    let (mut reader, mut writer) = ok(std::io::pipe(), "a pipe")?;
    // All a stream holds: taken whole, since the pipe is empty.
    let full = vec![0u8; sumi_abi::STREAM_CAPACITY];
    ok(writer.write_all(&full), "filling the pipe")?;
    let before = settled_frames(job)?;
    let mut command = Command::new(program);
    let spawned = command
        .arg("one")
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(Stdio::null())
        .spawn();
    // The command holds the pipe's write end: without it the end of the output is the
    // child's.
    drop(command);
    let mut child = ok(spawned, &format!("starting {program}"))?;
    let measured = (|| {
        // Ten settled readings in a row that agree (some 400 ms): a start takes a few
        // milliseconds.
        let mut with = settled_frames(job)?;
        let mut same = 0;
        while same < 10 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let now = settled_frames(job)?;
            same = if now == with { same + 1 } else { 0 };
            with = now;
        }
        if ok(child.try_wait(), &format!("asking for {program}'s end"))?.is_some() {
            return Err(format!("{program} ended with its output's pipe full"));
        }
        Ok(with.saturating_sub(before))
    })();
    // Read whatever happened, so the program can end.
    let mut said = Vec::new();
    let read = reader.read_to_end(&mut said);
    let status = ok(child.wait(), &format!("waiting for {program}"))?;
    let _ = fs::remove_file("/tmp/c.out");
    let cost = measured?;
    ok(read, &format!("reading what {program} printed"))?;
    if status.code() != Some(3) || said.get(full.len()..) != Some(CHELLO_SAID) {
        return Err(format!(
            "{program}: {status} and printed {:?}",
            String::from_utf8_lossy(said.get(full.len()..).unwrap_or_default())
        ));
    }
    Ok(cost)
}

/// How often [`tcc_cost`] reads the compiler's job.
const SAMPLE_MS: u64 = 20;

/// What one compile costs (phase 7.8 Task 10; spec §6's measurements; pre-flight A15): `tcc`
/// compiles and links `hello.c` into `/tmp/stdfs.h`, started in a job of its own below this
/// process's, which holds nothing else. While it runs the job's usage is read every
/// [`SAMPLE_MS`] ms (the job's report gives what it is charged now: no peak and no handles),
/// and the largest frames and kernel bytes read are printed with the time the compile took
/// (a measurement, not asserted). It must end with 0 and leave a file.
fn tcc_cost() -> Result<(), String> {
    const OUT: &str = "/tmp/stdfs.h";
    let job = startup::take("job").ok_or("no job handle")?;
    let own = job_create(
        Handle(job.as_raw_handle()),
        &sumi_abi::JobLimits::UNLIMITED,
        0,
    )
    .map_err(|e| format!("job_create: {e:?}"))?;
    let measured = (|| {
        let given = handle_duplicate(own, sumi_abi::JOB_RIGHTS)
            .map_err(|e| format!("duplicating the job: {e:?}"))?;
        // SAFETY: `given` is a handle this process owns and gives to the command alone.
        let given = unsafe { OwnedHandle::from_raw_handle(given.0) };
        let started = std::time::Instant::now();
        let mut child = ok(
            Command::new("/bin/tcc")
                .args(["-o", OUT, "/sys/share/test/tcc/hello.c"])
                .job(given)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn(),
            "starting tcc",
        )?;
        let (mut frames, mut kernel_bytes) = (0, 0);
        let status = loop {
            if let Ok(usage) = job_usage(own) {
                frames = frames.max(usage.frames);
                kernel_bytes = kernel_bytes.max(usage.kernel_bytes);
            }
            if let Some(status) = ok(child.try_wait(), "asking for tcc's end")? {
                break status;
            }
            std::thread::sleep(std::time::Duration::from_millis(SAMPLE_MS));
        };
        let ms = started.elapsed().as_millis();
        let mut said = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut said);
        }
        if !status.success() {
            return Err(format!("tcc hello.c: {status} ({said:?} on stderr)"));
        }
        let len = ok(fs::metadata(OUT), &format!("the size of {OUT}"))?.len();
        if len == 0 {
            return Err(format!("tcc hello.c ended with 0 and {OUT} is empty"));
        }
        println!(
            "tcc_cost: {ms} ms, {frames} frames and {kernel_bytes} kernel bytes at most \
             (sampled every {SAMPLE_MS} ms), {len} bytes written"
        );
        Ok(())
    })();
    let _ = fs::remove_file(OUT);
    close(&[own]);
    measured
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
