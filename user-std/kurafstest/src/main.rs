//! The Kura boot's test client (phase 10 stage 3, Task 8; it replaces stage 2's `kuratest`):
//! `std` files on `kurafsd`, over two boots on one disk (xtask's `kura_boot_check`). It runs as
//! root and works in `/home/root` (the Kura image's accounts are root alone), which it waits
//! for first (`kurafsd` makes it at start). The separate `desktop-pressure`
//! fixture launches this client from Fude as an ordinary user instead,
//! without the Kura boot's startup handles. See [`desktop_pressure`].
//!
//! - **The first boot** (no `data` yet): writes `data` ([`DATA_LEN`] bytes of [`pattern`]) and
//!   `note` ([`NOTE_1`]) and `sync_all`s both: `wrote and synced`. Then its own storage (Task
//!   11, `storage = own 8MiB`): it writes [`STORAGE_FILE`] ([`STORAGE_KEPT`]) in
//!   [`STORAGE_DIR`] and syncs it: `storage written`; its view holds that path alone of
//!   `/var` (no `/var/log`): `storage alone`. Leave a sparse clone in its private
//!   phase [`interrupt_clone`]. Then write `uncommitted` ([`UNCOMMITTED_LEN`]
//!   bytes of [`UNCOMMITTED_BYTE`]) with no sync: `uncommitted change made`, and waits for
//!   ever, while xtask kills QEMU: the cut.
//! - **The second boot** (`data` there): reads `data` back byte for byte and `note`, and finds
//!   `uncommitted` gone (`NotFound`): `read back passed`. Check the sparse
//!   source and absent destination [`verify_clone_source`]. Its storage file reads
//!   [`STORAGE_KEPT`] again: `storage read back`; and the same file through the start handle
//!   `storage` (a directory connection on [`STORAGE_DIR`]): `storage handle agrees`. Both
//!   before `kurafsd`'s test stop below, which ends that connection. Then it holds `note` open, appends
//!   [`NOTE_2`] and syncs. This first changed client sync stops `kurafsd`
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

/// Exercise a real deferred reply, then stop reading during a burst.
fn observe_apps(apps: String) -> Result<(), String> {
    use sumi_proto::dir::watch as w;
    use sumi_rt::watch::Watch;
    fs::create_dir_all(&apps).map_err(|e| e.to_string())?;
    let view = ns::root().ok_or("no root")?;
    let until = deadline_after(30_000_000_000);
    let mut stream =
        Watch::open(view, &apps, until).map_err(|s| format!("watch open {}", StatusName(s)))?;
    let initial = stream
        .scan(until)
        .map_err(|s| format!("initial scan {}", StatusName(s)))?;
    let name = format!("{apps}/One.app");
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        fs::create_dir(name)
    });
    let first = stream
        .wait(until)
        .map_err(|s| format!("watch wait {}", StatusName(s)))?;
    writer
        .join()
        .map_err(|_| "writer died")?
        .map_err(|e| e.to_string())?;
    if first.name != "One.app" || first.op != w::CREATE {
        return Err("missing bundle creation".into());
    }
    fs::rename(format!("{apps}/One.app"), format!("{apps}/Two.app")).map_err(|e| e.to_string())?;
    let moved = stream
        .wait(until)
        .map_err(|s| format!("watch move {}", StatusName(s)))?;
    if moved.op != w::RENAME
        || moved.object != first.object
        || moved.to != "Two.app"
        || moved.name != first.name
    {
        return Err("wrong bundle rename".into());
    }
    for i in 0..18 {
        let name = format!("{apps}/Transient{i}.app");
        fs::create_dir(&name)
            .and_then(|_| fs::remove_dir(&name))
            .map_err(|e| e.to_string())?;
    }
    let marker = stream
        .wait(until)
        .map_err(|s| format!("overflow {}", StatusName(s)))?;
    if marker.op != w::OVERFLOW {
        return Err("missing final overflow".into());
    }
    let fresh = stream
        .scan(until)
        .map_err(|s| format!("rescan {}", StatusName(s)))?;
    let mut independent = std::collections::BTreeMap::new();
    for row in fs::read_dir(&apps).map_err(|e| e.to_string())? {
        let item = row.map_err(|e| e.to_string())?;
        let name = item.file_name().to_string_lossy().into_owned();
        let (h, _) = ns::open(
            view,
            &format!("{apps}/{name}"),
            sumi_proto::dir::DIRECTORY,
            until,
        )
        .map_err(|_| "directory open")?;
        let id = file::stat_full(h, until)
            .map_err(|_| "directory identity")?
            .file_id;
        let _ = handle_close(h);
        independent.insert(name, id);
    }
    if fresh != independent || fresh.get("Two.app") != Some(&first.object) {
        return Err("watch diverged".into());
    }
    fs::remove_dir(format!("{apps}/Two.app")).map_err(|e| e.to_string())?;
    let removed = stream.wait(until).map_err(|_| "watch removal")?;
    if removed.op != w::REMOVE
        || removed.object != first.object
        || stream.scan(until) != Ok(initial)
    {
        return Err("wrong removal".into());
    }
    let _ = handle_close(view);
    Ok(())
}

/// Leave a multi-batch clone in its private phase. Keep both connections
/// open while the runner cuts power. A short copy or a streamed fallback
/// would never exercise the durable staging record.
fn interrupt_clone(log: Handle) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};
    use sumi_proto::{
        HEADER_LEN, NAME_MAX, OK, Status, dir,
        dir::cloning::{CloneTo, MORE, Source},
        from_error,
        header::Header,
    };
    let source = path("source");
    let mut f = fs::File::create(&source).map_err(|e| format!("source: {e}"))?;
    for n in 0..40u8 {
        f.seek(SeekFrom::Start(u64::from(n) * 131072))
            .and_then(|_| f.write_all(&[n + 1; 4096]))
            .map_err(|e| format!("sparse write: {e}"))?;
    }
    f.sync_all().map_err(|e| format!("sparse sync: {e}"))?;
    drop(f);
    let until = || deadline_after(30_000_000_000);
    let view = ns::root().ok_or("no root")?;
    let (src, _) =
        ns::open(view, &source, 0, until()).map_err(|e| format!("clone source: {e:?}"))?;
    let (dst, _) = ns::open(view, HOME, dir::DIRECTORY, until())
        .map_err(|e| format!("clone parent: {e:?}"))?;
    let send = |handle, req: &mut [u8], expected: Status| -> Result<(), String> {
        let mut reply = [0; HEADER_LEN];
        let got = sumi_rt::call(handle, req, &[], &mut reply, &mut [], until())
            .map_err(|e| format!("clone call: {:?}", from_error(e)))?;
        // call stamps the transaction id onto the outgoing request.
        let h = Header::decode(req).map_err(|e| format!("{e:?}"))?;
        let r = Header::decode(&reply).map_err(|e| format!("{e:?}"))?;
        if h.txid == 0
            || got.handles != 0
            || got.bytes as usize != HEADER_LEN
            || r != h.reply(expected)
        {
            return Err(format!("clone reply: {}", StatusName(r.status)));
        }
        Ok(())
    };
    let token = 0x5c10;
    let mut bytes = [0; HEADER_LEN + 12 + NAME_MAX];
    let len = Source { token }
        .encode(&mut bytes)
        .map_err(|e| format!("{e:?}"))?;
    send(src, &mut bytes[..len], OK)?;
    let len = CloneTo {
        token,
        mode: 0o600,
        name: "interrupted",
    }
    .encode(&mut bytes)
    .map_err(|e| format!("{e:?}"))?;
    send(dst, &mut bytes[..len], MORE)?;
    require_absent()?;
    // The test process lives until power is cut. These raw handles have
    // no Drop action and the peer keeps its lease.
    let _ = debug_write(log, "private clone batch committed");
    Ok(())
}

fn require_absent() -> Result<(), String> {
    match fs::metadata(path("interrupted")) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("private destination lookup: {e}")),
        Ok(_) => Err("partial destination visible".into()),
    }
}

fn verify_clone_source() -> Result<(), String> {
    use std::io::{Seek, SeekFrom};
    require_absent()?;
    let mut f = fs::File::open(path("source")).map_err(|e| e.to_string())?;
    if f.metadata().map_err(|e| e.to_string())?.len() != 39 * 131072 + 4096 {
        return Err("clone source size changed".into());
    }
    let mut buf = [0; 4096];
    for n in 0..40u8 {
        f.seek(SeekFrom::Start(u64::from(n) * 131072))
            .and_then(|_| f.read_exact(&mut buf))
            .map_err(|e| format!("read sparse: {e}"))?;
        if buf != [n + 1; 4096] {
            return Err(format!("source extent {n} changed"));
        }
        if n != 39 {
            f.read_exact(&mut buf).map_err(|e| e.to_string())?;
            if buf != [0; 4096] {
                return Err(format!("source hole {n} changed"));
            }
        }
    }
    Ok(())
}

/// The first boot (module docs); returns only on a failure.
fn first_boot(log: Handle) -> Result<(), String> {
    observe_apps(path("Applications"))?;
    let _ = debug_write(log, "watch converged after overflow");
    let data: Vec<u8> = (0..DATA_LEN).map(pattern).collect();
    write_synced("data", &data)?;
    write_synced("note", NOTE_1.as_bytes())?;
    let _ = debug_write(log, "wrote and synced");
    storage_written(log)?;
    interrupt_clone(log)?;
    fs::write(path("uncommitted"), [UNCOMMITTED_BYTE; UNCOMMITTED_LEN])
        .map_err(|e| format!("write uncommitted: {e}"))?;
    let _ = debug_write(log, "uncommitted change made");
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// The second boot's reading back (module docs).
fn read_back() -> Result<(), String> {
    verify_clone_source()?;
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
    let (conn, _) =
        ns::open(storage, STORAGE_FILE, 0, until).map_err(|s| format!("stage open {s}"))?;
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
    let view = ns::root().ok_or("no root for restart watch")?;
    let mut watch_before = sumi_rt::watch::Watch::open(view, HOME, deadline_after(2_000_000_000))
        .map_err(|_| "register before restart")?;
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
            Ok(note) if note == want.as_bytes() => {
                if watch_before.scan(deadline_after(2_000_000_000)).is_ok() {
                    return Err("stale watch survived restart".into());
                }
                drop(watch_before);
                let mut fresh =
                    sumi_rt::watch::Watch::open(view, HOME, deadline_after(2_000_000_000))
                        .map_err(|_| "register after restart")?;
                let list = fresh
                    .scan(deadline_after(2_000_000_000))
                    .map_err(|_| "rescan after restart")?;
                let _ = handle_close(view);
                if !list.contains_key("note") {
                    return Err("note missing after rescan".into());
                }
                let _ = debug_write(log, "watch reopened after restart");
                return Ok(());
            }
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

/// Only installed by `cargo xtask desktop-pressure`, on an automated
/// graphical boot with a fresh 128 MiB disk. Fude launches it as an
/// ordinary user. No storage grant, service handle or special quota.
fn desktop_pressure() -> Result<(), String> {
    use std::io;
    const BASE: &str = "/home/shelltest/k5-scratch";
    const MIB: usize = 1 << 20;
    // Refuse to use an existing directory. Never remove anything that
    // this invocation did not create.
    fs::create_dir(BASE).map_err(|e| format!("scratch: {e}"))?;
    observe_apps(format!("{BASE}/Applications"))?;
    fs::remove_dir(format!("{BASE}/Applications")).map_err(|e| e.to_string())?;
    let mut created = Vec::new();
    let mut written = 0;
    let mut block = vec![0x5c; MIB / 8];
    let fill = (|| -> io::Result<()> {
        for i in 0..128 {
            let path = format!("{BASE}/{i}");
            let mut f = fs::File::create_new(&path)?;
            created.push(path);
            for _ in 0..8 {
                block[..8].copy_from_slice(&(written as u64).to_le_bytes());
                f.write_all(&block)?;
                written += block.len();
            }
            f.sync_all()?;
        }
        Ok(())
    })();
    let exhausted = matches!(fill, Err(ref e) if e.kind() == ErrorKind::StorageFull);
    for path in created {
        fs::remove_file(path).map_err(|e| format!("release: {e}"))?;
    }
    fs::remove_dir(BASE).map_err(|e| format!("remove scratch: {e}"))?;
    if !exhausted || written < 32 * MIB {
        return Err(format!(
            "expected pool pressure after sustained writes, got {fill:?} at {written}"
        ));
    }
    let mut proof = fs::File::create_new("/home/shelltest/k5-pressure")
        .map_err(|e| format!("post-pressure create: {e}"))?;
    proof
        .write_all(b"rescan matched, space exhausted and recovered\n")
        .and_then(|_| proof.sync_all())
        .map_err(|e| format!("post-pressure sync: {e}"))
}

mod recovery;
fn main() -> std::process::ExitCode {
    let check = match std::env::args().nth(1).as_deref() {
        Some("--desktop-pressure") => Some(desktop_pressure()),
        Some("--before-restore") => Some(recovery::prepare()),
        Some("--check-restore") => Some(recovery::verify()),
        _ => None,
    };
    if let Some(result) = check {
        return match result {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("desktop qualification failed: {e}");
                std::process::ExitCode::FAILURE
            }
        };
    }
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
