//! The Kura boot's test client (phase 10 stage 3, Task 8; it replaces stage 2's `kuratest`):
//! `std` files on `kurafsd`, over two boots on one disk (xtask's `kura_boot_check`). It runs as
//! root and works in `/home/root` (the Kura image's accounts are root alone), which it waits
//! for first (`kurafsd` makes it at start).
//!
//! - **The first boot** (no `data` yet): writes `data` ([`DATA_LEN`] bytes of [`pattern`]) and
//!   `note` ([`NOTE_1`]) and `sync_all`s both: `wrote and synced`. Then its own storage (Task
//!   11, `storage = own 8MiB`): it writes [`STORAGE_FILE`] ([`STORAGE_KEPT`]) in
//!   [`STORAGE_DIR`] and syncs it: `storage written`; its view holds that path alone of
//!   `/var` (no `/var/log`): `storage alone`. Then writes `uncommitted` ([`UNCOMMITTED_LEN`]
//!   bytes of [`UNCOMMITTED_BYTE`]) with no sync: `uncommitted change made`, and waits for
//!   ever, while xtask kills QEMU: the cut.
//! - **The second boot** (`data` there): reads `data` back byte for byte and `note`, and finds
//!   `uncommitted` gone (`NotFound`): `read back passed`. Its storage file reads
//!   [`STORAGE_KEPT`] again: `storage read back`; and the same file through the start handle
//!   `storage` (a directory connection on [`STORAGE_DIR`]): `storage handle agrees`. Both
//!   before `kurafsd`'s test stop below, which ends that connection. Then it holds `note` open, appends
//!   [`NOTE_2`] and syncs; that is `kurafsd`'s first commit of this start, after which it stops
//!   (its test argument `exit_after_commit 1`, ruling R62). The held file's next read must
//!   answer an error within [`HELD_ERROR_WAIT`] (not hang). A new open, retried for up to
//!   [`REOPEN_WAIT`] while `kurafsd` restarts, finds [`NOTE_2`] there: `restart_seen`.
//! - **The open allowance** (Task 9, item 7; after the restart, so `kurafsd` never stops
//!   again, ruling R62): it opens `note` [`OPENS`] times and holds them all: `opens held 256`.
//!   The next open must be refused by `kurafsd`'s allowance (`OutOfMemory`, the admission's
//!   `NoMemory`). Then it closes them all, and one more open, retried for up to
//!   [`AFTER_CLOSE_WAIT`] while `kurafsd` reads the closes, must work: only then `257th
//!   refused`, so the line also says `kurafsd` kept serving.
//!
//! On any failure it logs `FAILED: {what}` and exits 1. Exit codes: 0 the second boot passed;
//! 1 a step failed; 2 no log handle. The first boot does not exit.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, bootstrap, deadline_after, debug_format, debug_write, file, handle_close, ns,
};

/// Root's home, where it works.
const HOME: &str = "/home/root";
/// How long `/home/root` may take to appear (`kurafsd` waits for the disk and opens the pool
/// first; TCG is slow).
const HOME_WAIT: Duration = Duration::from_secs(60);
/// The length of its file `data` (stage 2's).
const DATA_LEN: u64 = 200_000;
/// Its file `note` after the first boot's sync, and what the second boot appends.
const NOTE_1: &str = "written on Sumi, boot 1\n";
const NOTE_2: &str = "read back on Sumi, boot 2\n";
/// The file `uncommitted`, never synced.
const UNCOMMITTED_LEN: usize = 4096;
const UNCOMMITTED_BYTE: u8 = 0xAB;
/// How long the held file's read may take to answer its error once `kurafsd` stopped.
const HELD_ERROR_WAIT: Duration = Duration::from_secs(2);
/// How long a new open of `note` is retried while `kurafsd` restarts.
const REOPEN_WAIT: Duration = Duration::from_secs(5);
/// How long between tries.
const RETRY: Duration = Duration::from_millis(50);
/// How many opens of `note` it holds at once: `kurafsd`'s allowance per app (its
/// `OPENS_PER_APP`).
const OPENS: usize = 256;
/// How long the open after closing them all is retried while `kurafsd` reads the closes.
const AFTER_CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Its own storage in its view (`sumi_config::STORAGE_VIEW_PREFIX` and its node name), the
/// file it keeps there over the two boots, and what that file holds.
const STORAGE_DIR: &str = "/var/private/kurafstest";
const STORAGE_FILE: &str = "x";
const STORAGE_KEPT: &[u8] = b"kept";
/// A path of `/var` that views keeping `/var` have, and its own does not.
const VAR_LOG: &str = "/var/log";
/// How long a request on the start handle `storage` may take, in nanoseconds.
const STORAGE_REQUEST_NS: u64 = 5_000_000_000;

/// Byte `i` of the file `data` (stage 2's pattern).
fn pattern(i: u64) -> u8 {
    (i.wrapping_mul(31) ^ (i >> 12)) as u8
}

fn path(name: &str) -> String {
    format!("{HOME}/{name}")
}

/// Writes `bytes` to the new file `name` and syncs it.
fn write_synced(name: &str, bytes: &[u8]) -> Result<(), String> {
    let mut f = fs::File::create(path(name)).map_err(|e| format!("create {name}: {e}"))?;
    f.write_all(bytes)
        .map_err(|e| format!("write {name}: {e}"))?;
    f.sync_all().map_err(|e| format!("sync {name}: {e}"))
}

/// The first boot's storage (module docs): its file written and synced, and nothing else of
/// `/var` in its view.
fn storage_written(log: Handle) -> Result<(), String> {
    let at = format!("{STORAGE_DIR}/{STORAGE_FILE}");
    let mut f = fs::File::create(&at).map_err(|e| format!("create {at}: {e}"))?;
    f.write_all(STORAGE_KEPT)
        .map_err(|e| format!("write {at}: {e}"))?;
    f.sync_all().map_err(|e| format!("sync {at}: {e}"))?;
    let _ = debug_write(log, "storage written");
    match fs::metadata(VAR_LOG) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{VAR_LOG}: {e} (not NotFound)")),
        Ok(_) => return Err(format!("{VAR_LOG} is in its view")),
    }
    let _ = debug_write(log, "storage alone");
    Ok(())
}

/// The second boot's storage (module docs): the file through its view, then through the start
/// handle `storage`.
fn storage_read_back(log: Handle, storage: Handle) -> Result<(), String> {
    let at = format!("{STORAGE_DIR}/{STORAGE_FILE}");
    let kept = fs::read(&at).map_err(|e| format!("read {at}: {e}"))?;
    if kept != STORAGE_KEPT {
        return Err(format!("{at} is {:?}", String::from_utf8_lossy(&kept)));
    }
    let _ = debug_write(log, "storage read back");
    let (conn, _) = ns::open(storage, STORAGE_FILE, 0, deadline_after(STORAGE_REQUEST_NS))
        .map_err(|s| {
            format!(
                "open {STORAGE_FILE} on the storage handle: {}",
                StatusName(s)
            )
        })?;
    let read = file::read_all(conn, 64, deadline_after(STORAGE_REQUEST_NS));
    let _ = handle_close(conn);
    match read {
        Ok(bytes) if bytes == STORAGE_KEPT => {
            let _ = debug_write(log, "storage handle agrees");
            Ok(())
        }
        Ok(bytes) => Err(format!(
            "{STORAGE_FILE} on the storage handle is {:?}",
            String::from_utf8_lossy(&bytes)
        )),
        Err(s) => Err(format!(
            "read {STORAGE_FILE} on the storage handle: {}",
            StatusName(s)
        )),
    }
}

/// The first boot (module docs); returns only on a failure.
fn first_boot(log: Handle) -> Result<(), String> {
    let data: Vec<u8> = (0..DATA_LEN).map(pattern).collect();
    write_synced("data", &data)?;
    write_synced("note", NOTE_1.as_bytes())?;
    let _ = debug_write(log, "wrote and synced");
    storage_written(log)?;
    fs::write(path("uncommitted"), [UNCOMMITTED_BYTE; UNCOMMITTED_LEN])
        .map_err(|e| format!("write uncommitted: {e}"))?;
    let _ = debug_write(log, "uncommitted change made");
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// The second boot's reading back (module docs).
fn read_back() -> Result<(), String> {
    let data = fs::read(path("data")).map_err(|e| format!("read data: {e}"))?;
    let differs = data
        .iter()
        .enumerate()
        .find(|&(i, &b)| b != pattern(i as u64))
        .map(|(i, _)| i as u64);
    // A shorter file differs where it ends, a longer one where `data` should.
    let len = data.len() as u64;
    if let Some(at) = differs.or_else(|| (len != DATA_LEN).then(|| len.min(DATA_LEN))) {
        return Err(format!("data differs at {at}"));
    }
    let note = fs::read(path("note")).map_err(|e| format!("read note: {e}"))?;
    if note != NOTE_1.as_bytes() {
        return Err(format!("note is {:?}", String::from_utf8_lossy(&note)));
    }
    match fs::metadata(path("uncommitted")) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("uncommitted: {e}")),
        Ok(_) => Err("the uncommitted change survived the cut".into()),
    }
}

/// Stage an exact replacement while the selected directory is still live.
/// A service restart invalidates that authority even if all names survive.
fn stage_save(storage: Handle) -> Result<Vec<u8>, String> {
    use sumi_proto::dir::publish::{Prior, Publish};
    let until = deadline_after(STORAGE_REQUEST_NS);
    let (conn, _) = ns::open(storage, STORAGE_FILE, 0, until).map_err(|s| format!("stage open {s}"))?;
    let stat = file::stat_full(conn, until);
    let _ = handle_close(conn);
    let stat = stat.map_err(|s| format!("stage stat {s}"))?;
    let mut b = vec![0; 256];
    let len = Publish {
        name: STORAGE_FILE,
        prior: Some(Prior {
            service: stat.service_id,
            file: stat.file_id,
            mtime_ns: stat.mtime_ns,
            bytes: STORAGE_KEPT,
        }),
        bytes: b"stale replacement",
    }
    .encode(&mut b)
    .map_err(|s| format!("stage publish {s}"))?;
    b.truncate(len);
    Ok(b)
}

fn stale_save(storage: Handle, request: &mut [u8]) -> Result<(), String> {
    let result = sumi_rt::call(
        storage,
        request,
        &[],
        &mut [0; 16],
        &mut [],
        deadline_after(STORAGE_REQUEST_NS),
    );
    if !matches!(result, Err(sumi_rt::Error::PeerClosed)) {
        return Err("old directory did not close on restart".into());
    }
    Ok(())
}

/// The second boot's restart (module docs).
fn restart(log: Handle) -> Result<(), String> {
    let mut held = OpenOptions::new()
        .read(true)
        .append(true)
        .open(path("note"))
        .map_err(|e| format!("open note to append: {e}"))?;
    held.write_all(NOTE_2.as_bytes())
        .map_err(|e| format!("append to note: {e}"))?;
    held.sync_all().map_err(|e| format!("sync note: {e}"))?;
    // `kurafsd` stops after that commit: the held file's next read answers an error, soon.
    let answered = Arc::new(AtomicBool::new(false));
    let watch = Arc::clone(&answered);
    std::thread::spawn(move || {
        std::thread::sleep(HELD_ERROR_WAIT);
        if !watch.load(Ordering::Acquire) {
            let _ = debug_write(log, "FAILED: the held file's read did not answer in 2 s");
        }
    });
    let start = Instant::now();
    let mut buf = [0u8; 64];
    let read = held.read(&mut buf);
    answered.store(true, Ordering::Release);
    match read {
        Ok(n) => return Err(format!("the held file still reads ({n} bytes)")),
        Err(_) if start.elapsed() > HELD_ERROR_WAIT => {
            return Err(format!("the held file's read took {:?}", start.elapsed()));
        }
        Err(_) => {}
    }
    drop(held);
    let want = format!("{NOTE_1}{NOTE_2}");
    let start = Instant::now();
    loop {
        match fs::read(path("note")) {
            Ok(note) if note == want.as_bytes() => return Ok(()),
            Ok(note) => return Err(format!("note is {:?}", String::from_utf8_lossy(&note))),
            Err(e) if start.elapsed() >= REOPEN_WAIT => {
                return Err(format!("reopen note after the restart: {e}"));
            }
            Err(_) => std::thread::sleep(RETRY),
        }
    }
}

/// The open allowance (module docs).
fn allowance(log: Handle) -> Result<(), String> {
    let mut held = Vec::with_capacity(OPENS);
    for i in 1..=OPENS {
        let f = fs::File::open(path("note")).map_err(|e| format!("open {i} of note: {e}"))?;
        held.push(f);
    }
    let _ = debug_format(log, format_args!("opens held {}", held.len()));
    match fs::File::open(path("note")) {
        Err(e) if e.kind() == ErrorKind::OutOfMemory => {}
        Err(e) => {
            return Err(format!(
                "open {} of note: {e} (not the allowance)",
                OPENS + 1
            ));
        }
        Ok(_) => return Err(format!("open {} of note was let through", OPENS + 1)),
    }
    drop(held);
    let start = Instant::now();
    loop {
        match fs::File::open(path("note")) {
            Ok(_) => return Ok(()),
            Err(e) if start.elapsed() >= AFTER_CLOSE_WAIT => {
                return Err(format!("open of note after closing {OPENS}: {e}"));
            }
            Err(_) => std::thread::sleep(RETRY),
        }
    }
}

fn run(log: Handle, storage: Handle) -> Result<&'static str, String> {
    let start = Instant::now();
    while fs::metadata(HOME).is_err() {
        if start.elapsed() >= HOME_WAIT {
            return Err(format!("no {HOME}"));
        }
        std::thread::sleep(RETRY);
    }
    match fs::metadata(path("data")) {
        Err(e) if e.kind() == ErrorKind::NotFound => first_boot(log).map(|()| ""),
        Err(e) => Err(format!("data: {e}")),
        Ok(_) => {
            read_back()?;
            let _ = debug_write(log, "read back passed");
            // Before the test stop: `kurafsd`'s restart ends the start handle's connection.
            storage_read_back(log, storage)?;
            let mut save = stage_save(storage)?;
            restart(log)?;
            stale_save(storage, &mut save)?;
            let _ = debug_write(log, "old save directory closed");
            let _ = debug_write(log, "restart_seen");
            allowance(log)?;
            Ok("257th refused")
        }
    }
}

fn main() -> std::process::ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return std::process::ExitCode::from(2);
    };
    let Some(storage) = boot.take("storage") else {
        let _ = debug_write(log, "FAILED: no start handle storage");
        return std::process::ExitCode::from(1);
    };
    match run(log, storage) {
        Ok(line) => {
            let _ = debug_write(log, line);
            std::process::ExitCode::SUCCESS
        }
        Err(what) => {
            let _ = debug_format(log, format_args!("FAILED: {what}"));
            std::process::ExitCode::from(1)
        }
    }
}
