//! Init (`init`, spec §12.5): the first userspace program, started by the kernel from the
//! ramdisk, and the root supervisor. It never exits.
//!
//! 1. Takes its bootstrap handles and maps the ramdisk (sized from the archive itself,
//!    `sumi_initrd::archive_len`).
//! 2. Creates the `system` job, inside its own app (the root's); everything else lives below
//!    it, `nsd` and each child an app of its own (hardening spec §4.6). `init` runs in the root
//!    job itself, so it cannot have a reserved leaf job: `system`'s frames and kernel bytes
//!    are capped at what the root has left less `init`'s reserve (`INIT_RESERVE_*`), which
//!    keeps that much for `init` alone (hardening spec §4.3).
//! 3. Serves `/boot` (`sumi-bootfs`'s tree of the ramdisk) on the node connection it gives the
//!    namespace service, through `sumi_rt::serve::Server`. The ramdisk's `private/` is never in
//!    the tree (plan 7d Task 2, invariant A1): a direct child granted `private` gets its own
//!    files of `private/<node>/` instead, each as a read-only memory object (`private:<file>`).
//!    It keeps the code authority (`code_authority`, phase 7.8: `CODE`, with which a holder
//!    freezes a memory object into code), for the direct children granted
//!    `code_authority`, each of which gets a duplicate (`CODE_AUTHORITY_RIGHTS`) at every
//!    start. `init` uses it itself for one thing (Task 4: `spawn` runs only code): it freezes
//!    every copy of a ramdisk file it makes, those it starts its children from (handed to
//!    `spawn` without `MAP`, so the loader copies them as before) and those `/boot`'s
//!    `GetVmo` hands out.
//!    It keeps a duplicate of the root job that can only list and describe (`READ`, phase
//!    7.6) for the direct children granted `process_list` (`privd` alone, `sumi-config`
//!    checks), each of which gets a `PROCESS_LIST_RIGHTS` duplicate at every start.
//!    It keeps the clock authority (`clock_authority`, phase 12 part A: `SET_CLOCK`, with which
//!    a holder sets the wall clock) for the direct child granted `clock_authority` (`clockd`
//!    alone, `sumi-config` checks), which gets a duplicate at every start; `init` never sets
//!    the clock itself.
//!    A `Stat` of a `/boot` node names it: the node's index and 1, and this server's id.
//! 4. Starts `nsd` in a job below `system` (spec §11.5's limits, with the reserve
//!    `sumi_ns::nsd_reserve()` derives from its budgets) with `boot` and `admin`, and
//!    keeps `admin`'s client end as its own system-view connection (scope `/`). `nsd` is never
//!    restarted (§11.7): when it ends, `init` logs it, kills `system` and waits forever.
//! 5. Parses the boot module's first stage. On ordinary boots (`etc/services.conf`)
//!    the nodes replaced by `etc/rescue.conf` are held back. An explicit recovery
//!    boot (`etc/recovery-v1.conf` instead) requires a valid rescue stage and
//!    discards the replaced nodes entirely, including the normal `kurafsd`.
//!    An invalid or ambiguous first stage starts no configured services.
//! 6. Starts its direct children in config order (`sumi_rt::supervise`, never escalating). With
//!    a rescue stage, then runs the boot decision ([`boot`], `sumi_supervise::boot`).
//!    Explicit recovery goes straight to the rescue stage. Ordinary boots use the Shift
//!    answer from `dispd`, the held `kurafsd` and its storage report, then the second stage
//!    from `/sys` ([`system`]), or the rescue stage instead (with a teardown of the normal
//!    start when it began). Without one (isolated test images) the held
//!    nodes and the second stage start as before 6J-5. Then it runs its loop on one port:
//!    `/boot` requests, children's exits, `nsd`'s exit and the restart timer; the account
//!    service given up there goes to rescue too, with a rescue stage. A child with `storage = own` (phase 10 stage 3, Task 11) gets its own
//!    volume from `kurafsd`'s storage node, which `init` opens once in its own view and keeps
//!    (`Ctx::storage`); a `kurafsd` still starting holds the request until its pool is open
//!    (KuraFS 6J-5b), and the start waits for it, with any retry, at most
//!    `supervise::STORAGE_WAIT_NS`. While a
//!    start, the second stage's read or a boot ask waits for a service (the storage ask as
//!    long as `kurafsd` answers `Pending`: `sumi_supervise::boot`) `init` goes on serving
//!    `/boot`, which `kurafsd` reads as it starts ([`serve_until`]); every other packet,
//!    children's exits included, waits for the loop. Each normal start of `kurafsd` gets the
//!    boot latch (KuraFS 6L-2b, `sumi_supervise::latch`), a memory object made once here and
//!    kept for the whole boot, writable until a start records the system it serves, so a
//!    restart serves the same system.
//! 7. Watches the whole machine's use (phase 7.8 Task 1, pre-flight A7): every
//!    [`USAGE_LOOK_NS`] it reads the root job's usage and cap, and logs
//!    `root job uses <u> of its <l> frames, <f> free` the first time and whenever the usage
//!    moved by [`USAGE_STEP_FRAMES`] or more since the last line. The root job counts every
//!    job, so this is what the boot and the sessions take; the boot modules are not in it (no
//!    job pays for them: their size lowers `<l>`, the cap the kernel sets at boot).
//!
//! Exit codes (it returns only if it cannot go on): 1 a bootstrap handle is missing; 2 the
//! ramdisk cannot be mapped; 3 no port, job, timer or `/boot` server; 4 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

mod boot;
mod control;
mod rescue;
mod system;
mod verifier;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use sumi_bootfs::{NodeId, Response, Tree};
use sumi_config::{BOOT, INIT_RESERVE_FRAMES, INIT_RESERVE_KERNEL_BYTES, ROOT};
use sumi_initrd::{Archive, BLOCK};
use sumi_proto::{Status, UNAVAILABLE, dir};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::{Children, Ctx, How};
use sumi_rt::{
    Error, Handle, JOB_NEW_APP, JobLimits, MsgInfo, PROCESS_LIST_RIGHTS, Packet, SIG_EXITED,
    WAIT_FOREVER, bootstrap, channel_create, clock_get, debug_format, debug_write, file,
    handle_close, handle_duplicate, job_create, job_info, job_kill, job_usage, port_create,
    port_wait, process_status, rights, spawn, vm, vmo_create, vmo_freeze, vmo_read, vmo_write,
    wait_async,
};
use sumi_supervise::boot::{Next, SecondStage, accounts_gave_up};
use sumi_supervise::{AfterPacket, after_packet};

#[cfg(feature = "desktop-tests")]
mod desktop;
mod graphical;
mod power;
use sumi_rt::{SIG_PEER_CLOSED, SIG_READABLE};
const PAGE: u64 = 4096;
/// The largest ramdisk `init` maps (1 GiB).
const INITRD_MAX: usize = 1 << 30;
/// `nsd`'s exit is watched under this key; a start's wait for a child ([`serve_until`]) under
/// [`WAIT_KEY`]; the children from [`CHILDREN_KEY`] up, and the `/boot` server from
/// `serve::KEY_BASE` up.
const NSD_KEY: u64 = 1;
const WAIT_KEY: u64 = 2;
const CHILDREN_KEY: u64 = 0x100;
/// The first stage's held-back nodes (KuraFS 6J-5: those the rescue stage replaces, started on
/// a normal start) and the rescue stage's, far above the second stage's
/// (`system::SYSTEM_CHILDREN_KEY`).
const HELD_KEY: u64 = CHILDREN_KEY + 0x2_0000;
const RESCUE_KEY: u64 = CHILDREN_KEY + 0x3_0000;
const VERIFY_KEY: u64 = CHILDREN_KEY + 0x4_0000;
/// The namespace service's job (spec §11.5): its caps and its reserve both from `sumi-ns`,
/// where a host test checks the reserve against the caps (`nsd_reserve_covers_its_budgets`).
const NSD_LIMITS: JobLimits = JobLimits {
    kernel_bytes: sumi_ns::NSD_CAP_KERNEL_BYTES,
    frames: sumi_ns::NSD_CAP_FRAMES,
    processes: 1,
    threads: 1,
    max_priority: 24,
    reserve_kernel_bytes: sumi_ns::nsd_reserve().1,
    reserve_frames: sumi_ns::nsd_reserve().0,
};
/// The rights of a debug-log handle a child gets.
const LOG_RIGHTS: u32 = rights::WRITE | rights::DUPLICATE | rights::TRANSFER;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Maps the ramdisk object `initrd` read-only and returns its archive's bytes. Its length
/// comes from the archive's own headers (carried item 4). The object may be larger (a loader
/// or `tar` may pad it); only the archive's prefix is used.
fn map_initrd(initrd: Handle) -> Result<&'static [u8], Error> {
    let len = sumi_initrd::archive_len(
        |at, block: &mut [u8; BLOCK]| vmo_read(initrd, at as u64, block).is_ok(),
        INITRD_MAX,
    )
    .map_err(|_| Error::Invalid)?;
    // `vmo_map` maps the whole object, so the address range must hold all of it.
    let size = mapped_size(initrd, len as u64)?;
    let base = vm::map_anywhere(initrd, size, 0)?;
    // SAFETY: the object's first `size >= len` bytes are mapped readable at `base` from here
    // on (init never unmaps them), and the handle lacks WRITE, so no one changes them through
    // it.
    Ok(unsafe { core::slice::from_raw_parts(base as *const u8, len) })
}

/// The bytes a mapping of `vmo` covers (its size rounded up to a page), given that its first
/// `len` bytes (`len > 0`) are readable. There is no size query, so it searches for the first
/// unreadable page: one read when the object ends within the archive's last page, at most
/// about 2·log2(pages) reads otherwise. `Invalid` past [`INITRD_MAX`].
fn mapped_size(vmo: Handle, len: u64) -> Result<u64, Error> {
    let readable = |page: u64| vmo_read(vmo, page * PAGE, &mut [0u8; 1]).is_ok();
    let max = INITRD_MAX as u64 / PAGE;
    // Pages `..=lo` are readable, page `hi` is not.
    let mut lo = len.saturating_sub(1) / PAGE;
    let mut hi = lo + 1;
    while readable(hi) {
        if hi >= max {
            return Err(Error::Invalid);
        }
        lo = hi;
        hi = (hi * 2).min(max);
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if readable(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(hi * PAGE)
}

/// The `/boot` server's handler: the tree, and what each connection is a connection to.
struct Boot<'a> {
    power: power::Power,
    tree: &'a Tree<'static>,
    /// Each accepted connection's node, and whether it is a node connection (`NODE`).
    conns: BTreeMap<u64, (NodeId, bool)>,
    /// The code authority: every `GetVmo` copy is frozen before it goes (phase 7.8 Task 4),
    /// so `spawn` takes a `/boot` program as code.
    code: Option<Handle>,
}

impl Handler for Boot<'_> {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        if let Some(result) = self.power.open(open) {
            return result;
        }
        let from = match open.from {
            None => Tree::root(),
            // Every accepted connection is in `conns`; an unknown one is not served (it must
            // not widen to the root).
            Some(conn) => match self.conns.get(&conn) {
                Some(&(n, _)) => n,
                None => return Err(UNAVAILABLE),
            },
        };
        // Read-only: an open that would write is refused (`Tree::open`).
        let node = self.tree.open(from, open.path, open.flags)?;
        self.conns
            .insert(open.conn, (node, open.flags & dir::NODE != 0));
        Ok(self.tree.kind(node))
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        if self.power.connections.contains(&conn) {
            close(handles);
            return self.power.request(info, msg);
        }
        let Some(&(node, node_conn)) = self.conns.get(&conn) else {
            close(handles);
            return None;
        };
        let bytes = match self.tree.request(node, node_conn, msg) {
            Response::Reply(bytes) => {
                close(handles);
                bytes
            }
            Response::GetVmo { header, data } => {
                // Only the installed broker, independent of how this connection opened it.
                let tag = if self.tree.lookup(Tree::root(), "bin/appd") == Ok(node) {
                    sumi_rt::SYSTEM_IMAGES
                        .iter()
                        .position(|name| *name == "appd")
                        .map_or(0, |i| i as u64 + 1)
                } else {
                    0
                };
                return Some(file::answer_get_image(
                    &header, data, handles, self.code, tag,
                ));
            }
        };
        Some(Reply {
            bytes,
            handles: Vec::new(),
        })
    }

    fn closed(&mut self, conn: u64) {
        self.power.connections.remove(&conn);
        self.conns.remove(&conn);
    }
}

/// A fresh memory object holding the ramdisk file at `path` (a `/boot` path), to spawn from:
/// frozen through the code authority `code` (phase 7.8 Task 4: `spawn` runs only code), and
/// handed over without `MAP` (`file::run_copied`), so the loader copies it into the child's
/// job as before. Without the authority the object goes as it is, and `spawn` refuses it.
fn program(tree: &Tree, path: &str, code: Option<Handle>) -> Result<Handle, Error> {
    let rest = path
        .strip_prefix(BOOT)
        .and_then(|r| r.strip_prefix('/'))
        .ok_or(Error::Invalid)?;
    let data = tree
        .lookup(Tree::root(), rest)
        .ok()
        .and_then(|n| tree.file(n))
        .ok_or(Error::Invalid)?;
    let vmo = vmo_create((data.len() as u64).max(1))?;
    if let Err(e) = vmo_write(vmo, 0, data) {
        close(&[vmo]);
        return Err(e);
    }
    let Some(code) = code else {
        return Ok(vmo);
    };
    let frozen = vmo_freeze(code, vmo);
    close(&[vmo]);
    file::run_copied(frozen?)
}

/// The most private files a node gets (each a bootstrap handle).
const PRIVATE_FILES_MAX: usize = 8;
/// The rights of a private file's memory object: read it, and `TRANSFER` so that it can go in
/// the node's bootstrap (a spawn moves each handle and needs it); no write, map or duplicate.
const PRIVATE_RIGHTS: u32 = rights::READ | rights::TRANSFER;

/// The private files of the node `node` (`sumi_bootfs::private_files`): a fresh memory object
/// per file, read-only, for the grant `private`. `Invalid` past [`PRIVATE_FILES_MAX`].
fn private(archive: &Archive, node: &str) -> Result<Vec<(String, Handle)>, Error> {
    let files = sumi_bootfs::private_files(archive, node);
    if files.len() > PRIVATE_FILES_MAX {
        return Err(Error::Invalid);
    }
    let mut out: Vec<(String, Handle)> = Vec::new();
    for (name, data) in files {
        let made = vmo_create((data.len() as u64).max(1)).and_then(|vmo| {
            let copy = vmo_write(vmo, 0, data).and_then(|()| handle_duplicate(vmo, PRIVATE_RIGHTS));
            close(&[vmo]);
            copy
        });
        match made {
            Ok(h) => out.push((name, h)),
            Err(e) => {
                for (_, h) in &out {
                    close(&[*h]);
                }
                return Err(e);
            }
        }
    }
    Ok(out)
}

/// How often `init` looks at the root job's usage (see the module docs, 7).
const USAGE_LOOK_NS: u64 = 2_000_000_000;
/// The least move of the root job's usage, in frames (1 MiB), that `init` logs again.
const USAGE_STEP_FRAMES: u64 = 256;

/// The root job's usage as `init` last logged it, and when it looks next (see the module
/// docs, 7).
struct UsageWatch {
    root: Handle,
    logged: Option<u64>,
    next: u64,
}

impl UsageWatch {
    fn new(root: Handle) -> Self {
        UsageWatch {
            root,
            logged: None,
            next: clock_get(),
        }
    }

    /// Looks if it is time: logs the usage the first time and whenever it moved by
    /// [`USAGE_STEP_FRAMES`] or more. A refused read logs nothing (the handle has `MANAGE`).
    fn look(&mut self, log: Handle) {
        let now = clock_get();
        if now < self.next {
            return;
        }
        self.next = now.saturating_add(USAGE_LOOK_NS);
        let (Ok(caps), Ok(used)) = (job_info(self.root), job_usage(self.root)) else {
            return;
        };
        let moved = self
            .logged
            .is_none_or(|last| last.abs_diff(used.frames) >= USAGE_STEP_FRAMES);
        if moved {
            self.logged = Some(used.frames);
            let _ = debug_format(
                log,
                format_args!(
                    "root job uses {} of its {} frames, {} free",
                    used.frames,
                    caps.frames,
                    caps.frames.saturating_sub(used.frames)
                ),
            );
        }
    }
}

/// The `system` job's limits (hardening spec §4.3): frames and kernel bytes capped at what the
/// root job has left now less `init`'s reserve, so `init`, which runs in the root job itself,
/// always has that much; the rest unlimited.
fn system_limits(root: Handle) -> Result<JobLimits, Error> {
    let (caps, used) = (job_info(root)?, job_usage(root)?);
    let left = |cap: u64, used: u64, reserve: u64| cap.saturating_sub(used).saturating_sub(reserve);
    Ok(JobLimits {
        frames: left(caps.frames, used.frames, INIT_RESERVE_FRAMES),
        kernel_bytes: left(
            caps.kernel_bytes,
            used.kernel_bytes,
            INIT_RESERVE_KERNEL_BYTES,
        ),
        ..JobLimits::UNLIMITED
    })
}

/// Starts the namespace service (spec §11.5): in a job of its own below `system`, with
/// `debug_log`, `boot` and `admin`, from a frozen copy of its program (the code authority
/// `code`, [`program`]). Returns its process (`WAIT | MANAGE`), watched for its exit on
/// `port`.
fn start_nsd(
    tree: &Tree,
    code: Option<Handle>,
    log: Handle,
    system: Handle,
    port: Handle,
    boot: Handle,
    admin: Handle,
) -> Result<Handle, Error> {
    let elf = program(tree, "/boot/bin/nsd", code);
    // An app of its own (hardening §4.6): `nsd` counts nothing against anyone else's.
    let job = job_create(system, &NSD_LIMITS, JOB_NEW_APP);
    let child_log = handle_duplicate(log, LOG_RIGHTS);
    let (elf, job, child_log) = match (elf, job, child_log) {
        (Ok(e), Ok(j), Ok(l)) => (e, j, l),
        (e, j, l) => {
            for h in [e, j, l].into_iter().flatten() {
                close(&[h]);
            }
            close(&[boot, admin]);
            return Err(Error::NoMemory);
        }
    };
    let spawned = spawn(
        job,
        elf,
        None,
        &[child_log, boot, admin],
        b"debug_log\0boot\0admin\0",
        "nsd",
        None,
        &[],
    );
    close(&[elf]);
    let process = match spawned {
        Ok((_, p)) => p,
        Err(e) => {
            close(&[child_log, boot, admin, job]);
            return Err(e);
        }
    };
    // `nsd`'s job is closed: it ends with `nsd`, and `system` covers it.
    close(&[job]);
    let kept = handle_duplicate(process, rights::WAIT | rights::MANAGE);
    close(&[process]);
    let kept = kept?;
    wait_async(kept, SIG_EXITED, port, NSD_KEY)?;
    Ok(kept)
}

/// `init`'s `Ctx::wait` (phase 10 stage 3, Task 11): waits until one of `signals` is asserted
/// on `h` (a reply's channel end readable or its peer closed; a child's process exited, for
/// `Children::stop_all`, shutdown Task 5), or until `deadline_ns` (`TimedOut`), serving `/boot`
/// meanwhile: the child a start waits for (`kurafsd`, answering a storage step) may be reading
/// `/boot` as it starts, as a child asked to stop may as it stops, and without this both would
/// wait until the deadline. Every other packet is held, in order, for the loop, which takes
/// them before it waits again (a stopped child's exit packet among them: `Children::packet`
/// finds no instance for it). A packet of an earlier wait that timed out may end this one
/// early; its caller looks at `h` again. The deadline holds under steady
/// `/boot` traffic (`port_wait` answers a queued packet even past it): once the clock is at or
/// past it, the packet in hand is served or held and the wait ends `TimedOut`
/// ([`after_packet`]).
fn serve_until(
    port: Handle,
    serving: &RefCell<(Server, Boot<'_>)>,
    held: &RefCell<VecDeque<Packet>>,
    h: Handle,
    signals: u32,
    deadline_ns: u64,
) -> Result<(), Error> {
    wait_async(h, signals, port, WAIT_KEY)?;
    loop {
        let packet = port_wait(port, deadline_ns)?;
        let next = after_packet(packet.key == WAIT_KEY, clock_get(), deadline_ns);
        if next == AfterPacket::Done {
            return Ok(());
        }
        {
            let mut serving = serving.borrow_mut();
            let (server, handler) = &mut *serving;
            if server.owns(packet.key) {
                server.dispatch(&packet, handler);
            } else {
                held.borrow_mut().push_back(packet);
            }
        }
        if next == AfterPacket::ServeThenTimedOut {
            return Err(Error::TimedOut);
        }
    }
}

/// The namespace service ended: every view is gone and nothing can rebuild them (§11.7).
/// Logs it, kills `system` and waits forever, so the boot log stays readable.
fn nsd_ended(log: Handle, nsd: Handle, system: Handle, port: Handle) -> ! {
    let status = process_status(nsd).unwrap_or_default();
    let _ = debug_format(
        log,
        format_args!(
            "namespace service nsd ended ({}); system stopped",
            How(status)
        ),
    );
    let _ = job_kill(system);
    // Watches are one-shot and none is renewed: the packets left run out.
    loop {
        let _ = port_wait(port, WAIT_FOREVER);
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(root), Some(identity), Some(hardware), Some(initrd)) = (
        boot.take("debug_log"),
        boot.take("root_job"),
        boot.take("identity_authority"),
        boot.take("hardware_authority"),
        boot.take("initrd"),
    ) else {
        return 1;
    };
    // The system log's source: passed on only to direct children granted `log_source`.
    let log_source = boot.take("log_source");
    // The framebuffer (when the kernel has one): passed on only to direct children granted
    // `framebuffer` (the display manager).
    let graphical = boot.take("graphical-fb");
    let framebuffer = graphical.or_else(|| boot.take("framebuffer"));
    let bytes = match map_initrd(initrd) {
        Ok(b) => b,
        Err(e) => {
            let _ = debug_format(log, format_args!("cannot map the ramdisk: {e:?}"));
            return 2;
        }
    };
    let archive = Archive::new(bytes);
    let (mut tree, skipped) = Tree::from_archive(&archive);
    // What `Stat` names `/boot`'s server by (with a node's id: which file it is).
    tree.set_service_id(file::service_id());
    for s in &skipped {
        let _ = debug_format(
            log,
            format_args!("/boot: skipped \"{}\": {}", s.path, s.why),
        );
    }
    let _ = debug_format(log, format_args!("serving /boot: {} files", tree.files()));
    // The code authority (phase 7.8): init keeps it and gives a duplicate to each direct
    // child granted `code_authority` (the file service that makes snapshots), and to
    // nothing else; init itself freezes its copies of the ramdisk's files with it.
    let code_authority = boot.take("code_authority");
    // The process list (phase 7.6, spec §5.4): a duplicate of the root job that can list and
    // describe (`READ`) and be duplicated for a child, nothing else (no `MANAGE`, `SPAWN` or
    // `APP`). Each direct child granted `process_list` (`privd` alone, which `sumi-config`
    // checks) gets a `PROCESS_LIST_RIGHTS` duplicate of it at every start. None if the
    // duplicate fails: `privd` then answers `processes.list` as unavailable.
    let process_list = handle_duplicate(root, PROCESS_LIST_RIGHTS | rights::DUPLICATE).ok();
    // The clock authority (phase 12 part A): passed on only to the direct child granted
    // `clock_authority` (`clockd` alone, which `sumi-config` checks).
    let clock_authority = boot.take("clock_authority");

    let (Ok(system), Ok(port), Ok((boot_client, boot_server)), Ok((admin_client, admin_server))) = (
        // In the root's app, `init`'s own: `system` is no app, only the jobs below it are.
        // Its handle keeps `APP` (the root's has it), so `init` starts apps below it.
        system_limits(root).and_then(|limits| job_create(root, &limits, 0)),
        port_create(),
        channel_create(),
        channel_create(),
    ) else {
        let _ = debug_write(log, "no system job, port or channels");
        return 3;
    };
    let Ok(mut server) = Server::new(port, boot_server) else {
        let _ = debug_write(log, "cannot serve /boot");
        return 3;
    };
    server.set_log(log);
    let authority = boot.take("power_authority");
    let handler = Boot {
        power: power::Power::new(log),
        tree: &tree,
        conns: BTreeMap::new(),
        code: code_authority,
    };
    // The `/boot` server, used by the loop and by a start's wait ([`serve_until`]), never both
    // at once; and the packets such a wait held for the loop.
    let serving = RefCell::new((server, handler));
    let held = RefCell::new(VecDeque::new());

    let nsd = match start_nsd(
        &tree,
        code_authority,
        log,
        system,
        port,
        boot_client,
        admin_server,
    ) {
        Ok(nsd) => nsd,
        Err(e) => {
            let _ = debug_format(log, format_args!("cannot start nsd: {e:?}; system stopped"));
            let _ = job_kill(system);
            loop {
                let _ = port_wait(port, WAIT_FOREVER);
            }
        }
    };

    {
        let (server, handler) = &mut *serving.borrow_mut();
        if let Err(status) = handler.power.bind(server, admin_client) {
            let _ = debug_format(log, format_args!("cannot bind power node: {status}"));
            return 5;
        }
    }

    let first = rescue::load(&tree, &skipped, log);
    let rescue_stage = first.as_ref().and_then(|b| b.rescue.as_ref());
    let mut nodes = first
        .as_ref()
        .map_or_else(Vec::new, |b| b.first.children_of(ROOT).cloned().collect());
    #[cfg(feature = "desktop-tests")]
    let inner = desktop::Fixture::default();
    #[cfg(not(feature = "desktop-tests"))]
    let inner = sumi_rt::supervise::NoHooks;
    let mut hooks = graphical::Startup::new(inner, &mut nodes, log, graphical.is_some());
    // The boot latch (KuraFS 6L-2b): one memory object for the whole boot, kept here and
    // never closed, in which the storage service's first start records the system it serves
    // so that a restart serves the same one (`sumi_proto::storage::latch`).
    hooks.latch = match vmo_create(sumi_proto::storage::latch::LATCH_LEN as u64) {
        Ok(latch) => Some(latch),
        Err(e) => {
            let _ = debug_format(
                log,
                format_args!("no boot latch ({e:?}): kurafsd starts no trial"),
            );
            None
        }
    };
    let elf = |path: &str| program(&tree, path, code_authority);
    let private = |node: &str| private(&archive, node);
    let wait = |h: Handle, signals: u32, deadline_ns: u64| {
        serve_until(port, &serving, &held, h, signals, deadline_ns)
    };
    let ctx = Ctx {
        log,
        job: system,
        // `system` holds `APP`: each child is an app of its own.
        new_apps: true,
        view: admin_client,
        scope: Some(admin_client),
        port,
        #[cfg(target_arch = "aarch64")]
        boot_time: boot.take("boot_time"),
        hardware_authority: Some(hardware),
        identity_authority: Some(identity),
        log_source,
        framebuffer,
        code_authority,
        process_list,
        clock_authority,
        elf: Some(&elf),
        private: Some(&private),
        storage: Cell::new(None),
        net_admin: Cell::new(None),
        wait: Some(&wait),
    };
    // On ordinary boots, the nodes the rescue stage replaces wait for the
    // boot decision. Explicit recovery already excluded them in boot::load.
    let (held_nodes, nodes): (Vec<_>, Vec<_>) = nodes
        .into_iter()
        .partition(|n| rescue_stage.is_some_and(|r| r.nodes.iter().any(|s| s.name == n.name)));
    let mut rescue_nodes: Vec<_> =
        rescue_stage.map_or_else(Vec::new, |r| r.children_of(ROOT).cloned().collect());
    // The password worker retains only its limiter and wiped workspace
    // through a rescan. Its absence cannot defeat public recovery.
    let isolated = rescue_nodes
        .iter()
        .position(|n| n.name == sumi_config::RESCUE_VERIFIER)
        .map(|i| rescue_nodes.remove(i));
    let mut verifier = verifier::Verifier::new(isolated);
    let (Ok(mut children), Ok(mut held_group), Ok(mut rescue_group)) = (
        Children::new(nodes, false, CHILDREN_KEY),
        Children::new(held_nodes, false, HELD_KEY),
        Children::new(rescue_nodes, false, RESCUE_KEY),
    ) else {
        let _ = debug_write(log, "cannot supervise");
        let _ = job_kill(system);
        return 3;
    };
    // `init` never escalates.
    let _ = children.start_with(&ctx, &mut hooks);
    let mut second: Option<Children> = None;
    // The boot decision, with a rescue stage: where it ended (the decision, the account
    // service's index in the second stage, whose give-up falls back to rescue, and the cause
    // and access the console is to show).
    let mut decided: Option<boot::Decided> = None;
    let mut control = control::Console::new();
    let mut local_power = None;
    match (&first, rescue_stage) {
        (Some(boot), Some(_)) => {
            let mut stages = boot::Stages {
                ctx: &ctx,
                hooks: &mut hooks,
                first: &children,
                held: &mut held_group,
                rescue: &mut rescue_group,
                control: &mut control,
                verifier: &mut verifier,
                second: &mut second,
            };
            decided = Some(stages.decide(boot));
        }
        (Some(boot), None) => {
            // Only ordinary boots can lack a rescue stage.
            let _ = held_group.start_with(&ctx, &mut hooks);
            // The cause is not used here (no rescue to fall back to).
            second = system::second_stage(&ctx, &boot.first, boot.text, log, &mut hooks, || true)
                .ok()
                .flatten();
            if boot.first.publishes(sumi_config::SYS) && second.is_none() {
                hooks.no_system();
            }
        }
        (None, _) => {}
    }

    let mut usage = UsageWatch::new(root);
    loop {
        #[cfg(feature = "desktop-tests")]
        if clock_get() >= usage.next {
            hooks.inner.sample(log, &children);
            if let Some(s) = &second {
                hooks.inner.sample(log, s);
            }
        }
        let (stop, deadline) =
            serving
                .borrow_mut()
                .1
                .power
                .poll(admin_client, port, hooks.login_for_stop());
        if let Some(action) = stop.or(local_power.take()) {
            control.retire();
            let reason = power::wire(action);
            hooks.stop(&ctx, reason);
            if let Some(group) = &mut second {
                group.stop_all(&ctx, reason);
            }
            // The storage service (normal or rescue, 6J-5) after the second stage and before
            // the first stage's early nodes, as in the first stage's own order.
            rescue_group.stop_all(&ctx, reason);
            if let Some(group) = &mut verifier.group {
                group.stop_all(&ctx, reason);
            }
            held_group.stop_all(&ctx, reason);
            children.stop_all(&ctx, reason);
            power::finish(log, authority, action, port);
        }
        usage.look(log);
        // What a start's wait held first, in order.
        let next = held.borrow_mut().pop_front();
        let packet: Packet = match next
            .map_or_else(|| port_wait(port, usage.next.min(deadline)), Ok)
        {
            Ok(p) => p,
            // Time to look at the root job's usage again (at the loop's top).
            Err(Error::TimedOut) => continue,
            // A port that fails once fails every time: nothing can be supervised any more.
            Err(e) => {
                let _ = debug_format(log, format_args!("port_wait failed: {e:?}; system stopped"));
                let _ = job_kill(system);
                return 4;
            }
        };
        if packet.key == power::VOTE {
            continue;
        }
        if control.owns(packet.key) {
            use sumi_proto::rescue::Control;
            if let Some(d) = decided.as_mut().filter(|d| d.rescue.is_some())
                && let Some(request) = control.take(&rescue_group)
            {
                ctx.log(format_args!("boot: confirmed recovery control {request:?}"));
                boot::sample_budget(&ctx, &rescue_group);
                if let Some(group) = &verifier.group {
                    boot::sample_budget(&ctx, group);
                }
                match request {
                    Control::Rescan => {
                        let mut stages = boot::Stages {
                            ctx: &ctx,
                            hooks: &mut hooks,
                            first: &children,
                            held: &mut held_group,
                            rescue: &mut rescue_group,
                            control: &mut control,
                            verifier: &mut verifier,
                            second: &mut second,
                        };
                        d.rescue = stages.rescan(&d.decision);
                    }
                    // Enter the ordinary reverse stop sequence at the loop's
                    // head. The power authority never leaves init.
                    Control::Restart => local_power = Some(sumi_power::Action::Reboot),
                    Control::ShutDown => local_power = Some(sumi_power::Action::PowerOff),
                }
            }
            continue;
        }
        if hooks.packet(&ctx, &packet) {
            continue;
        }
        #[cfg(feature = "desktop-tests")]
        if hooks.inner.handle(&ctx, packet.key, &mut children) {
            continue;
        }
        let boots = serving.borrow().0.owns(packet.key);
        if boots {
            let mut serving = serving.borrow_mut();
            let (server, handler) = &mut *serving;
            server.dispatch(&packet, handler);
        } else if packet.key == WAIT_KEY {
            // A wait's watch that fired after its wait ended: nothing to do.
        } else if packet.key == NSD_KEY {
            nsd_ended(log, nsd, system, port);
        } else if children.owns(packet.key) {
            let _ = children.packet_with(&ctx, &packet, &mut hooks);
        } else if held_group.owns(packet.key) {
            let _ = held_group.packet_with(&ctx, &packet, &mut hooks);
        } else if let Some(group) = verifier.group.as_mut().filter(|v| v.owns(packet.key)) {
            // Restart::Never. An unavailable verifier leaves public operations intact.
            let _ = group.packet_with(&ctx, &packet, &mut sumi_rt::supervise::NoHooks);
        } else if rescue_group.owns(packet.key) {
            // A restarted `rescued` is told at its start (6J-6, `boot::Handoff`).
            let told = decided.as_ref().and_then(|d| d.rescue);
            let mut handoff = boot::Handoff::new(&mut hooks, &mut control, told);
            let _ = rescue_group.packet_with(&ctx, &packet, &mut handoff);
        } else if let Some(group) = second.as_mut().filter(|s| s.owns(packet.key)) {
            let _ = group.packet_with(&ctx, &packet, &mut hooks);
            // Account storage given up (6J-5, owner ruling Q5): rescue, after a teardown.
            let gave_up = decided
                .as_ref()
                .and_then(|d| d.accounts)
                .is_some_and(|i| accounts_gave_up(group.state(i)));
            if gave_up && let Some(d) = decided.as_mut() {
                d.accounts = None;
                match d.decision.second(SecondStage::AccountsMissing) {
                    Next::Rescue { cause, teardown } => {
                        let mut stages = boot::Stages {
                            ctx: &ctx,
                            hooks: &mut hooks,
                            first: &children,
                            held: &mut held_group,
                            rescue: &mut rescue_group,
                            control: &mut control,
                            verifier: &mut verifier,
                            second: &mut second,
                        };
                        d.rescue = stages.go_rescue(&d.decision, cause, teardown);
                    }
                    next => ctx.log(format_args!(
                        "boot: decision input out of turn (account storage given up: {next:?})"
                    )),
                }
            }
        }
    }
}
