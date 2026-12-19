//! `kurafsd`, the Kura Filesystem service (phase 10 stage 3; KuraFS spec §5, §6, §7): `/home`,
//! `/etc` and `/var`, and since stage 4 `/usr`, `/applications`, and `/sys` and `/bin` (the
//! sealed volume `sys`, Task 7), from the Kura pool on `/dev/blk0`. The tree, the rule F1,
//! homes and the commit policy are `sumi-kurafs-serve`'s (host-tested); this binary holds the
//! wire (`conn.rs`, with its open path in `open.rs`), the shared versions (`versions.rs`), the
//! block adapter (`blk.rs`), the clock and the commit timer.
//!
//! 1. **Start.** Reads the wall clock once (`/dev/rtc0`, waited for up to 2 s, as `ramfsd`:
//!    the times it gives files). Waits up to `BLK_WAIT_NS` for `/dev/blk0`, opens it with
//!    `WRITE`, finds the Kura partition its GPT names and opens the pool there read-write at
//!    its last commit (read-only with the test argument `mount_read_only`): `pool on blk0 at
//!    commit {n}`. Only without a Kura disk (rulings R73,
//!    R96; `decide::no_pool`): no `/dev/blk0` within the wait, a blank disk (no partition
//!    table), no Kura partition, no Kura pool or one of another version, there is no pool in
//!    RAM: it logs `no Kura pool on blk0 ({why}); nothing to log in to until the rescue
//!    console`, stays up and answers every open below its nodes and every request `IO`
//!    (`conn::NoPool`; its supervisor's publish opens are accepted, so every mount stays bound
//!    and nothing hangs: `init` finds no second stage at once and starts nothing more, and the
//!    log screen, in front, shows the line). Any other failure (a busy or refused `/dev/blk0`,
//!    a damaged partition table, a disk error, a damaged pool) may hide a pool that is there:
//!    it is logged and it exits with 5, and its restart tries again.
//! 2. **Homes at start.** Every missing home of root and of each person in the `etc`
//!    volume's `passwd` (or `/boot/etc/passwd` when that is not there) is made, with the
//!    skeleton from `/boot/share/skel` (`Fs::homes_from`): `homes made: {m}` when it made
//!    any, nothing when every home is there.
//! 3. **Serving.** Its supervisor publishes the nodes `sys`, `bin`, `usr`, `applications`,
//!    `home`, `etc`, `var` (the tree; each but `home` and `bin` a volume's root, `bin` the
//!    directory `bin` of `sys`, so `/bin/x` and `/sys/bin/x` are one file; without that
//!    directory, as in a pool with an empty `sys`, the node's open is refused with `NOT_FOUND`
//!    and the rest is served), `admin` (`/admin/homes`, the homes protocol, unchanged from `ramfsd`'s:
//!    phase 7.6) and `storage` (`/admin/kurafs-storage`, Task 11, only in `init`'s view): on
//!    it, `init` sends `OpenStorage { name }` with the server end of a new channel for each
//!    service with `storage = own`; `kurafsd` makes the `Service` volume `service/NAME`
//!    (`0/0/0o700`) if it is missing and serves the end as a node connection on that volume's
//!    root
//!    (`Server::adopt_node`, trusted as `home` is: `init` gives the client end to `nsd` as an
//!    add of the service's view, at `/var/private/NAME`): `storage for {name} opened`. The
//!    identity of each connection is `ramfsd`'s rule (`Who::for_open`): the trusted stamp of
//!    an open on a node connection, else the held connection's own. Root is not special: every
//!    check is F1's (`sumi_ramfs::check_mode`). A connection reads or writes a file only if it
//!    was opened by someone who might (`Opened.read`, `Opened.write`). Ordinary mutations
//!    go through `Fs::with_room` (items 55 and 58). Private clone batches reserve
//!    space before mutation and commit individually. The memory rule: before each open and
//!    each request `sumi_ramfs::needs_heap_room` names, the heap's room is probed
//!    (`NO_SPACE` rather than an abort; also before a `GET_SLICE`). **Versions** (stage 4,
//!    `versions.rs`; R88, R89): `GET_SNAPSHOT` (execute permission) answers the file's shared
//!    frozen version, one memory object per version of a file, made at its first ask and
//!    charged to one of two quotas `kurafsd` makes on its own job at start (`sys`'s and every
//!    other volume's), never to the asker; when that budget has no room it is `ramfsd`'s copy
//!    on the asker's quota (R59), so a start never fails for lack of it. `GET_SLICE` answers
//!    the shared version of a file of `sys` the asker may read, and `UNSUPPORTED` off `sys` or
//!    without budget room. Both need the code authority. These memory charges
//!    are independent of Kura's persistent home limits. `GET_VMO` is `UNSUPPORTED`.
//!    Each client app may hold `OPENS_PER_APP` (256) connections, `ramfsd`'s 64 four times
//!    over: one costs at most `CONN_COST_MAX` bytes of heap, measured on the host (`open.rs`,
//!    item 7); the 257th open is refused with the allowance's `NoMemory`.
//! 4. **Commits** (plan "Commit cadence"). The loop waits on its port, then drains it (at most
//!    `DRAIN` more packets without waiting), then commits if a commit is due
//!    (`Fs::commit_due`: changes `COMMIT_INTERVAL_NS` old, `BATCH_OPS` calls, or
//!    `DIRTY_COMMIT_BLOCKS`) or a `SYNC` came: every `SYNC` drained is answered with that one
//!    commit's result (none needed when nothing changed), and `IO` whenever the pool has
//!    failed (`decide::sync_status`: what was written may be lost). A timer is armed at
//!    `Fs::next_commit_at` or the earliest pending maintenance deadline.
//!    After the drain's replies, one maintenance turn may run. A due
//!    repair takes priority over scrub and conversion. No worker runs
//!    after a stop request or a failed commit. While a connection holds an
//!    unconsumed, unexpired `kura.maintenance` approval, no maintenance turn,
//!    history cut or background-only commit runs (K-I2); the timer wakes at
//!    its expiry.
//! 5. **Failure** (§7.4). A pool that failed (a failed commit, `commit {n} failed: {error}`, or
//!    a disk error or `Gone` in any call: library rule) is logged; the replies already made are
//!    sent, and it exits with 5. `restart = always` reopens the pool at its last commit;
//!    clients' connections die with the process (`PEER_CLOSED`).
//! 6. **`STOP`** (shutdown spec §6.5, on its `lifecycle`, watched under `KEY_LIFECYCLE`): it
//!    reads no packet after it (the requests still queued on connections are never read; their
//!    clients see `PEER_CLOSED`). Every request read before it was applied whole and answered
//!    when it was read, so each write a client saw answered is in the pool's changes. Then the
//!    last commit (`Fs::close`: only if anything changed, and like every commit it ends with
//!    the disk's `FLUSH`); the `SYNC`s of that drain are answered with its result; then
//!    `pool closed clean at commit {n}` (the pool's commit after it, the one it had if nothing
//!    changed) and exit 0, or `closing the pool failed: {error}` and exit 5 (no retry: the pool
//!    opens at its last good commit next time). A pool in RAM is not committed: `pool in RAM
//!    dropped`, exit 0.
//!
//! **The test arguments** (`decide::test_args`, each at most once, in any order):
//! - `exit_after_commit N` (ruling R62; the `kura` boot only): it exits with 0 right after its
//!   N-th client sync commit (`stopping after commit {n} (test)`), armed only when the start made no
//!   home and the marker file `var/state/kurafsd/test-exit` is absent; it makes that marker in
//!   the change set of that N-th commit, so a restarted instance never stops again.
//! - `commit_interval_s N` (shutdown Task 7; the shutdown boots): changes are committed N
//!   seconds old instead of `COMMIT_INTERVAL_NS`'s 5 (`Fs::set_commit_interval`), so only the
//!   last commit on `STOP` writes what the boot wrote.
//! - `mount_read_only`, a word alone (6I-10; the guest evidence of row I07): the pool is
//!   opened `ReadOnly` (no maintenance recovery is resumed: a pool that needs one does not
//!   open), `pool on blk0 at commit {n}, read-only`. Every change is refused.
//!
//! **A read-only mount** keeps its health findings in memory only (owner ruling 2026-12-19
//! (b), design Q10): right after the open `Fs::observe_read_only_mount` opts in, so reads
//! record evidence for the owners' `kura status PATH` and the administrator's report, which
//! says they are lost at unmount. Nothing is queued or written: the maintenance scheduler
//! runs no scrub, repair or conversion on a read-only mount and never wakes for one, and
//! health turns wait for a writable pool, as before.
//!
//! Exit codes: 0 the test argument's stop, or a `STOP`; 1 a bootstrap handle is missing; 2 a
//! bad argument; 3 no port, timer or server; 4 the port failed; 5 the pool failed or did not
//! open, or the last commit failed.

mod blk;
mod cloning;
#[cfg(target_os = "sumi")]
mod conn;
mod decide;
#[cfg(target_os = "sumi")]
mod device;
mod maintenance;
mod open;
mod versions;

#[cfg(target_os = "sumi")]
mod program {
    use std::collections::BTreeMap;
    use std::process::ExitCode;
    use std::time::SystemTime;

    use sumi_kurafs::gpt::{self, GptError, KURA_POOL_TYPE};
    use sumi_kurafs::{Mode, ObjKind, Owner, Partition, Pool, ROOT_OBJ};
    use sumi_kurafs_serve::{
        Fs, SkelEntry,
        health::{Dates, Health},
    };
    use sumi_proto::Status;
    use sumi_rt::serve::{Reply, Server};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{
        Handle, Packet, SIG_SIGNALED, WAIT_FOREVER, bootstrap, clock_get, deadline_after,
        debug_format, debug_write, handle_close, ns, port_create, port_wait, timer_create,
        timer_set, wait_async,
    };

    use crate::blk::{BlkDisk, open_blk0};
    use crate::conn::{self, Kurafsd};
    use crate::decide::{NoPool, TestArgs, no_pool, sync_status, test_args};
    use crate::maintenance::dispatch::Maintenance;
    use crate::open::OPENS_PER_APP;
    use crate::versions::VersionStore;

    const SECOND: u64 = 1_000_000_000;
    /// How long `/dev/blk0` may take to appear.
    const BLK_WAIT_NS: u64 = 5 * SECOND;
    /// How long the wall clock may take to appear (as `ramfsd`).
    const RTC_WAIT_NS: u64 = 2 * SECOND;
    /// The accounts on `/boot`, read when the `etc` volume holds no `passwd`.
    const BOOT_PASSWD: &str = "/boot/etc/passwd";
    /// Where a new home's start files come from, and the ones it copies.
    const SKEL: &str = "/boot/share/skel";
    const SKEL_FILES: &[&str] = &[".config/fude/init"];
    /// The most bytes of a start file, or of the `etc` volume's `passwd`, read.
    const FILE_MAX: u64 = 1 << 20;
    /// The most packets taken without waiting after each one, before the commit.
    const DRAIN: usize = 64;
    /// The timer's port key (below the server's keys).
    const KEY_TIMER: u64 = 1;
    const KEY_LIFECYCLE: u64 = 2;
    /// The owner of what `kurafsd` makes itself (the test argument's marker's directories).
    const SYSTEM_OWNER: Owner = Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    /// The test argument's marker file (ruling R62), below the volume `var`.
    const TEST_MARKER: [&str; 3] = ["state", "kurafsd", "test-exit"];

    /// The disk the pool is on: the Kura partition of `/dev/blk0`.
    pub type PoolDisk = crate::device::Device;

    /// Nanoseconds since 1970 now (since boot if the wall clock was not read).
    pub fn now() -> u64 {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
    }

    /// Reads the wall clock once, after waiting for `/dev/rtc0` (std keeps its first reading).
    fn read_clock(log: Handle) {
        let rtc = ns::root().map(|view| {
            let got = ns::open_wait(view, "/dev/rtc0", 0, deadline_after(RTC_WAIT_NS));
            let _ = handle_close(view);
            got
        });
        match rtc {
            Some(Ok((conn, _))) => {
                let _ = handle_close(conn);
            }
            _ => {
                let _ = debug_write(log, "no wall clock: file times count from 1970");
            }
        }
        let _ = SystemTime::now();
    }

    /// The pool on `/dev/blk0`'s Kura partition, in `mode`; else why not, with words for the
    /// log ([`no_pool`] decides what that means).
    fn open_disk_pool(mode: Mode) -> Result<Pool<PoolDisk>, (NoPool, String)> {
        let channel = open_blk0(BLK_WAIT_NS)
            .map_err(|s| (NoPool::Device(s), format!("/dev/blk0: {}", StatusName(s))))?;
        let mut disk = BlkDisk::open(channel).map_err(|why| (NoPool::Disk, why))?;
        let (start, len) = match gpt::find(&mut disk, &KURA_POOL_TYPE) {
            Ok(Some(found)) => found,
            Ok(None) => return Err((NoPool::NoPartition, "no Kura partition".into())),
            Err(GptError::NoGpt) => {
                return Err((NoPool::Gpt(GptError::NoGpt), "no partition table".into()));
            }
            Err(e) => return Err((NoPool::Gpt(e), format!("partition table: {e:?}"))),
        };
        let mut part = Partition::new(disk, start, len)
            .map_err(|e| (NoPool::Partition, format!("Kura partition: {e:?}")))?;
        // A malformed maintenance sector must keep the original open error
        // and its address. Never continue a failed recovery via a normal open.
        // A read-only mount writes nothing: it resumes no recovery, and a
        // pool that needs one refuses its open.
        if mode == Mode::ReadWrite
            && let Err(e) = sumi_kurafs::purge::resume(&mut part)
        {
            let why = Pool::open(&mut part, Mode::ReadOnly).err();
            if let Some(why) = why {
                return Err((NoPool::Open(why), format!("pool: {why:?}")));
            }
            return Err((
                NoPool::Disk,
                format!("pool: maintenance recovery refused: {e:?}"),
            ));
        }
        Pool::open(PoolDisk::new(part), mode).map_err(|e| (NoPool::Open(e), format!("pool: {e:?}")))
    }

    /// The file at `path` below the root of volume `vol` of `fs`'s pool, if it is there (at
    /// most [`FILE_MAX`] bytes of it).
    fn pool_file(fs: &mut Fs<PoolDisk>, vol: &str, path: &[&str]) -> Option<Vec<u8>> {
        let pool = fs.pool_mut();
        let vol = pool.volume(vol).ok()??;
        let mut obj = ROOT_OBJ;
        for name in path {
            obj = pool.lookup(vol, obj, name.as_bytes()).ok()??;
        }
        let size = pool.stat(vol, obj).ok()?.size.min(FILE_MAX);
        let mut buf = vec![0u8; usize::try_from(size).ok()?];
        let n = pool.read(vol, obj, 0, &mut buf).ok()?;
        buf.truncate(n);
        Some(buf)
    }

    /// Makes the test argument's marker file (ruling R62) in `var`, root's.
    fn make_marker(fs: &mut Fs<PoolDisk>, now: u64) -> Result<(), String> {
        let pool = fs.pool_mut();
        let vol = pool
            .volume("var")
            .ok()
            .flatten()
            .ok_or_else(|| "no volume var".to_string())?;
        let mut at = ROOT_OBJ;
        for (i, name) in TEST_MARKER.iter().enumerate() {
            let kind = if i + 1 == TEST_MARKER.len() {
                ObjKind::File
            } else {
                ObjKind::Dir
            };
            let mode = if kind == ObjKind::File { 0o644 } else { 0o755 };
            at = match pool.lookup(vol, at, name.as_bytes()) {
                Ok(Some(obj)) => obj,
                Ok(None) => pool
                    .create(
                        vol,
                        at,
                        name.as_bytes(),
                        kind,
                        Owner {
                            mode,
                            ..SYSTEM_OWNER
                        },
                        now,
                    )
                    .map_err(|e| format!("{name}: {e:?}"))?,
                Err(e) => return Err(format!("{name}: {e:?}")),
            };
        }
        Ok(())
    }

    /// The start files of a new home, read once.
    fn skel_files() -> Vec<SkelEntry> {
        let mut out = Vec::new();
        for &rel in SKEL_FILES {
            let path = format!("{SKEL}/{rel}");
            let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= FILE_MAX);
            if small && let Ok(data) = std::fs::read(&path) {
                out.push(SkelEntry {
                    path: rel.to_string(),
                    dir: false,
                    data,
                });
            }
        }
        out
    }

    /// The loop's own state besides the handler's: the timer and the test argument.
    struct Cadence {
        port: Handle,
        timer: Handle,
        /// The monotonic deadline the timer is armed for, and whether a wait on it is queued.
        armed: Option<u64>,
        next_history: u64,
        watched: bool,
        /// Only syncs that commit changes count for the test. A recovery commit can
        /// happen before init even opens storage for the test client.
        exit_after: Option<u64>,
        commits: u64,
        /// A worker took the last turn: due health work goes first in the next (K-I3).
        health_first: bool,
    }

    impl Cadence {
        /// Wake for the next commit (wall time), expiry or maintenance (monotonic).
        fn arm(&mut self, k: &Kurafsd, at: Option<u64>, maintenance: &mut Maintenance) {
            let hold = maintenance.held(clock_get());
            let commit = at.map(|t| clock_get().saturating_add(t.saturating_sub(now())));
            // A held background commit and history cut wait for the hold's end.
            let commit = commit.map(|t| match hold {
                Some(h) if !foreground_changes(k) => t.max(h),
                _ => t,
            });
            let history = hold.map_or(self.next_history, |h| self.next_history.max(h));
            let Some(deadline) = commit
                .into_iter()
                .chain(k.copies.deadline())
                .chain(k.conns.values().filter_map(|c| {
                    c.pending
                        .as_ref()
                        .map(|(_, t)| t.saturating_add(120_000_000_000))
                }))
                .chain(k.conns.values().filter_map(|c| {
                    c.recovery
                        .as_ref()
                        .map(|s| s.touched.saturating_add(300_000_000_000))
                }))
                .chain(k.checks.deadline())
                // Health events wait for a hold like any background commit (K-I3).
                .chain(
                    k.health
                        .deadline(k.fs.pool())
                        .map(|t| hold.map_or(t, |h| t.max(h))),
                )
                .chain(Some(history))
                .chain(maintenance.deadline(k.fs.pool(), clock_get(), now()))
                .min()
            else {
                return;
            };
            if self.watched && self.armed.is_some_and(|a| a <= deadline) {
                return;
            }
            let armed = timer_set(self.timer, deadline).and_then(|()| {
                if !self.watched {
                    wait_async(self.timer, SIG_SIGNALED, self.port, KEY_TIMER)?;
                    self.watched = true;
                }
                Ok(())
            });
            match armed {
                Ok(()) => self.armed = Some(deadline),
                Err(e) => {
                    let _ = debug_format(k.log, format_args!("timer: {e:?}"));
                }
            }
        }

        /// One commit (with the marker first, if it is the test argument's): `Some(n)` if
        /// that was the commit the test argument stops after.
        fn commit(&mut self, k: &mut Kurafsd, client_sync: bool) -> Result<Option<u64>, Status> {
            let t = now();
            let stops = client_sync && self.exit_after == Some(self.commits + 1);
            if stops && let Err(why) = make_marker(&mut k.fs, t) {
                let _ = debug_format(k.log, format_args!("test marker: {why}"));
            }
            let n = k.fs.pool().last_commit() + 1;
            match k.fs.commit(t) {
                Ok(n) => {
                    self.commits += u64::from(client_sync);
                    Ok(stops.then_some(n))
                }
                Err(s) => {
                    let _ =
                        debug_format(k.log, format_args!("commit {n} failed: {}", StatusName(s)));
                    Err(s)
                }
            }
        }
    }

    /// Whether clients changed anything since the last commit: such a commit is due even
    /// under a maintenance hold (an approval it breaks is retried).
    fn foreground_changes(k: &Kurafsd) -> bool {
        k.fs.changed_calls() > 0 || k.fs.pool().dirty_blocks() > 0
    }

    /// Health events and integrity checkpoints: one commit, never in the calendar's turn and
    /// never while an approval holds background work (K-I2, K-I3). Health commits are dated by
    /// the validated clock, a Stage 5 acknowledgement by the raw one (as before Stage 6).
    fn health_turn(
        k: &mut Kurafsd,
        maintenance: &Maintenance,
        cadence: &Cadence,
    ) -> Result<bool, ()> {
        let mono = clock_get();
        if mono >= cadence.next_history || maintenance.held(mono).is_some() {
            return Ok(false);
        }
        let raw = now();
        let dates = Dates {
            raw,
            wall: k.wall.stamp(raw),
        };
        k.health.turn(k.fs.pool_mut(), mono, dates).map_err(|_| {
            let _ = debug_write(k.log, "health events failed; stopping to reopen");
        })
    }

    /// One health turn: whether it committed, or None when the service must stop (exit 5)
    /// because the turn failed or left the pool failed, as the commit paths do.
    fn health_step(k: &mut Kurafsd, maintenance: &Maintenance, cadence: &Cadence) -> Option<bool> {
        let done = health_turn(k, maintenance, cadence).ok()?;
        if k.fs.pool().is_failed() {
            let _ = debug_write(k.log, "the pool failed; stopping (a restart reopens it)");
            return None;
        }
        Some(done)
    }

    /// Hold publishing maintenance while any connection's maintenance approval waits for
    /// its consume (K-I2). Expiry or the connection's close releases it.
    fn hold(k: &Kurafsd, maintenance: &mut Maintenance) {
        let permits = k.conns.values().filter_map(|c| c.permit.as_deref());
        let mono = clock_get();
        maintenance.hold(crate::maintenance::hold(permits, mono), mono);
    }

    /// Whether `packet` is the lifecycle channel's and carries a `STOP` (shutdown spec §6.5;
    /// else it is watched again).
    fn stop_asked(own: Option<Handle>, port: Handle, packet: &Packet) -> bool {
        match own {
            Some(own) if packet.key == KEY_LIFECYCLE => {
                sumi_rt::lifecycle::on_packet(own, port, KEY_LIFECYCLE).is_some()
            }
            _ => false,
        }
    }

    /// After a `STOP` (module docs, 6): the last commit, unless the pool is in RAM; the
    /// drain's `SYNC`s answered with it; the line; the exit code.
    fn close(k: &mut Kurafsd, server: &mut Server) -> ExitCode {
        let closed = k.fs.close(now());
        let answer = sync_status(closed.map(|_| ()), k.fs.pool().is_failed());
        for (conn, header) in std::mem::take(&mut k.syncs) {
            let reply = Reply::status(&header, answer);
            server.send_reply(conn, reply, k);
        }
        match closed {
            Ok(n) => {
                let _ = debug_format(k.log, format_args!("pool closed clean at commit {n}"));
                ExitCode::SUCCESS
            }
            Err(s) => {
                let _ = debug_format(
                    k.log,
                    format_args!("closing the pool failed: {}", StatusName(s)),
                );
                ExitCode::from(5)
            }
        }
    }

    /// One packet: the server's, or the timer's.
    fn handle(
        k: &mut Kurafsd,
        server: &mut Server,
        cadence: &mut Cadence,
        packet: &Packet,
        own: Option<Handle>,
    ) -> bool {
        let mut stopping = false;
        match packet.key {
            KEY_TIMER => {
                cadence.watched = false;
                cadence.armed = None;
            }
            key if server.owns(key) => {
                server.dispatch(packet, k);
                // Storage ends its request opened, served before any other packet.
                k.adopt_storage(server);
                if let Some(task) = k.recovery_task.take() {
                    // A publication joins before a timer commit, STOP, or another
                    // writer. Keep consuming normal read requests in the meantime.
                    let port = cadence.port;
                    k.run_recovery(task, server, |srv, reader| {
                        match port_wait(port, deadline_after(1_000_000)) {
                            Ok(p) if stop_asked(own, port, &p) => {
                                stopping = true;
                                return false;
                            }
                            Ok(p) if p.key == KEY_TIMER => {
                                cadence.watched = false;
                                cadence.armed = None;
                            }
                            Ok(p) if srv.owns(p.key) => srv.dispatch(&p, reader),
                            Err(sumi_rt::Error::TimedOut) | Ok(_) => {}
                            Err(_) => return false,
                        }
                        true
                    });
                }
                k.wake_watches(server);
            }
            // The lifecycle channel's without a `STOP` (`stop_asked` watched it again).
            _ => {}
        }
        stopping
    }

    /// The no-pool state (R96): serves its nodes with `conn::NoPool` until the port fails
    /// (every request `IO`; its supervisor's publish opens accepted, so nothing hangs).
    fn serve_no_pool(log: Handle, outgoing: Handle) -> ExitCode {
        let Ok(port) = port_create() else {
            let _ = debug_write(log, "no port");
            return ExitCode::from(3);
        };
        let Ok(mut server) = Server::with_allowance(port, outgoing, OPENS_PER_APP) else {
            let _ = debug_write(log, "cannot answer on the nodes");
            return ExitCode::from(3);
        };
        server.set_log(log);
        let mut handler = conn::NoPool;
        let own = sumi_rt::lifecycle::take();
        if let Some(h) = own
            && sumi_rt::lifecycle::watch(h, port, KEY_LIFECYCLE).is_err()
        {
            return ExitCode::from(3);
        }
        loop {
            match port_wait(port, WAIT_FOREVER) {
                Ok(packet) if stop_asked(own, port, &packet) => return ExitCode::SUCCESS,
                Ok(packet) if server.owns(packet.key) => server.dispatch(&packet, &mut handler),
                Ok(_) => {}
                Err(e) => {
                    let _ = debug_format(log, format_args!("port failed: {e:?}"));
                    return ExitCode::from(4);
                }
            }
        }
    }

    pub fn main() -> ExitCode {
        let mut boot = bootstrap();
        let Some(log) = boot.take("debug_log") else {
            return ExitCode::from(1);
        };
        let Some(outgoing) = boot.take("outgoing") else {
            let _ = debug_write(log, "a bootstrap handle is missing");
            return ExitCode::from(1);
        };
        let code = boot.take("code_authority");
        let args: Vec<String> = std::env::args().skip(1).collect();
        let TestArgs {
            exit_after_commit: exit_after,
            commit_interval_ns,
            mount_read_only,
        } = match test_args(&args) {
            Ok(a) => a,
            Err(why) => {
                let _ = debug_format(log, format_args!("{why}; not starting"));
                return ExitCode::from(2);
            }
        };
        read_clock(log);
        let mode = if mount_read_only {
            Mode::ReadOnly
        } else {
            Mode::ReadWrite
        };
        let pool = match open_disk_pool(mode) {
            Ok(pool) => {
                let n = pool.last_commit();
                let ro = if pool.mode() == Mode::ReadOnly {
                    ", read-only"
                } else {
                    ""
                };
                let _ = debug_format(log, format_args!("pool on blk0 at commit {n}{ro}"));
                pool
            }
            Err((no, why)) if no_pool(no) => {
                let _ = debug_format(
                    log,
                    format_args!(
                        "no Kura pool on blk0 ({why}); nothing to log in to until the rescue console"
                    ),
                );
                return serve_no_pool(log, outgoing);
            }
            Err((_, why)) => {
                let _ = debug_format(
                    log,
                    format_args!("blk0: {why}; stopping (a restart tries again)"),
                );
                return ExitCode::from(5);
            }
        };
        let uuid = pool.uuid();
        let random_id = || {
            let mut id = [0; 16];
            sumi_rt::random_get(&mut id).map_err(sumi_proto::from_error)?;
            Ok(id)
        };
        let mut fs = Fs::new(pool, uuid, random_id);
        // A read-only mount keeps its findings in memory only (module docs).
        if fs.pool().mode() == Mode::ReadOnly
            && let Err(s) = fs.observe_read_only_mount()
        {
            let _ = debug_format(
                log,
                format_args!("read-only findings not kept: {}", StatusName(s)),
            );
        }
        if let Some(ns) = commit_interval_ns {
            fs.set_commit_interval(ns);
        }
        let skel = skel_files();
        let passwd = fs.reconcile_homes(now()).map(|r| {
            r.unwrap_or_else(|| {
                pool_file(&mut fs, "etc", &["passwd"])
                    .or_else(|| std::fs::read(BOOT_PASSWD).ok())
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default()
            })
        });
        let made = match passwd.and_then(|passwd| fs.homes_from(&passwd, &skel, now())) {
            Ok((_, made)) => {
                // Quiet when every home is there: a line only for a start that made some.
                if made > 0 {
                    let _ = debug_format(log, format_args!("homes made: {made}"));
                }
                made
            }
            Err(s) if fs.pool().is_failed() => {
                let _ = debug_format(log, format_args!("homes: {}; pool failed", StatusName(s)));
                return ExitCode::from(5);
            }
            Err(s) => {
                let _ = debug_format(log, format_args!("passwd: {}; no homes", StatusName(s)));
                0
            }
        };
        let marked = pool_file(&mut fs, "var", &TEST_MARKER).is_some();
        let exit_after = exit_after.filter(|_| made == 0 && !marked);
        let (Ok(port), Ok(timer)) = (port_create(), timer_create()) else {
            let _ = debug_write(log, "no port or timer");
            return ExitCode::from(3);
        };
        let Ok(mut server) = Server::with_allowance(port, outgoing, OPENS_PER_APP) else {
            let _ = debug_write(log, "cannot serve /home, /etc and /var");
            return ExitCode::from(3);
        };
        server.set_log(log);
        let _ = debug_write(log, "serving /sys /bin /usr /applications");
        // The shared versions' two quotas (R88); without them every start pays for its copy.
        let versions = code.and_then(|code| match VersionStore::new(code) {
            Ok(store) => Some(store),
            Err(s) => {
                let _ = debug_format(
                    log,
                    format_args!(
                        "no quota for shared versions ({}); every start pays for its own copy",
                        StatusName(s)
                    ),
                );
                None
            }
        });
        let own = sumi_rt::lifecycle::take();
        if let Some(own) = own
            && let Err(e) = sumi_rt::lifecycle::watch(own, port, KEY_LIFECYCLE)
        {
            let _ = debug_format(log, format_args!("cannot watch lifecycle: {e:?}"));
        }
        // One validated clock: seeded from the durable scrub times, shared by the
        // scheduler and every read that dates evidence (6I-4).
        let mut maintenance = Maintenance::new(fs.pool(), clock_get(), now());
        let health = Health::new(fs.pool());
        let mut k = Kurafsd {
            recovery_task: None,
            log,
            fs,
            skel,
            conns: BTreeMap::new(),
            code,
            versions,
            waiting: BTreeMap::new(),
            home_created: false,
            syncs: Vec::new(),
            stages: BTreeMap::new(),
            copies: Default::default(),
            adopting: Vec::new(),
            wall: maintenance.wall(),
            checks: Default::default(),
            health,
        };
        let mut cadence = Cadence {
            port,
            timer,
            armed: None,
            next_history: clock_get(),
            watched: false,
            exit_after,
            commits: 0,
            health_first: false,
        };
        let mut history = sumi_kurafs::Cadence::default();
        loop {
            hold(&k, &mut maintenance);
            // The in-memory read-only warning, shown by the public state (6I-8).
            let wall = k.wall.stamp(now());
            k.health.observe(k.fs.pool(), wall);
            k.fs.set_read_only_warning(k.health.read_only().is_some());
            cadence.arm(&k, k.fs.next_commit_at(), &mut maintenance);
            let packet = match port_wait(port, WAIT_FOREVER) {
                Ok(p) => p,
                Err(e) => {
                    let _ = debug_format(log, format_args!("port failed: {e:?}"));
                    return ExitCode::from(4);
                }
            };
            // A `STOP` ends the drain: nothing after it is read (module docs, 6).
            let mut foreground = server.owns(packet.key);
            let mut stopping = stop_asked(own, port, &packet);
            if !stopping {
                stopping = handle(&mut k, &mut server, &mut cadence, &packet, own);
                for _ in 0..DRAIN {
                    if stopping || k.fs.pool().is_failed() {
                        break;
                    }
                    match port_wait(port, 0) {
                        Ok(p) if stop_asked(own, port, &p) => {
                            stopping = true;
                            break;
                        }
                        Ok(p) => {
                            foreground |= server.owns(p.key);
                            stopping = handle(&mut k, &mut server, &mut cadence, &p, own);
                        }
                        Err(_) => break,
                    }
                }
            }
            if stopping {
                drop(maintenance);
                // Owed health work after the last client commit, within a small budget.
                if k.fs.sync(now()).is_ok() {
                    let raw = now();
                    let dates = Dates {
                        raw,
                        wall: k.wall.stamp(raw),
                    };
                    let _ = k.health.finish(k.fs.pool_mut(), clock_get, dates);
                }
                return close(&mut k, &mut server);
            }
            let now_mono = clock_get();
            k.copies.expire(now_mono);
            // An abandoned `kura check` ends here, without other traffic.
            k.checks.expire(now_mono);
            for c in k.conns.values_mut() {
                c.expire_recovery(now_mono);
            }
            // The drain's commit: due by the policy, or asked for by a `SYNC` (which needs one
            // only if anything changed), shared by every `SYNC` drained.
            let syncs = std::mem::take(&mut k.syncs);
            let changed = foreground_changes(&k);
            // The drain may have prepared or consumed an approval.
            hold(&k, &mut maintenance);
            let held = maintenance.held(now_mono).is_some();
            let mut stop = None;
            let mut result: Result<(), Status> = Ok(());
            if !k.fs.pool().is_failed()
                && ((k.fs.commit_due(now()) && (changed || !held))
                    || (!syncs.is_empty() && changed))
            {
                result = cadence
                    .commit(&mut k, !syncs.is_empty() && changed)
                    .map(|s| stop = s);
                // The commit's rebind emptied the repair queue: owed health work goes next,
                // so pending repairs hold an event back only until a commit; a refusal's
                // backoff (Busy, NoSpace) may add up to a minute (K-I3).
                cadence.health_first |= result.is_ok();
            }
            // A pool that failed (before the commit or in it) may have lost what was written.
            let answer = sync_status(result, k.fs.pool().is_failed());
            for (conn, header) in syncs {
                let reply = Reply::status(&header, answer);
                server.send_reply(conn, reply, &mut k);
            }
            if k.fs.pool().is_failed() {
                let _ = debug_write(log, "the pool failed; stopping (a restart reopens it)");
                return ExitCode::from(5);
            }
            if let Some(n) = stop {
                let _ = debug_format(log, format_args!("stopping after commit {n} (test)"));
                return ExitCode::SUCCESS;
            }
            // Recovery publications have joined and SYNC replies are out.
            // A worker and the history calendar never share a turn.
            if k.home_created {
                cadence.next_history = clock_get();
            }
            // Alternate with a busy worker (a long scrub), so due health work is never
            // starved; it waits for pending repairs anyway, so it never delays one.
            if std::mem::take(&mut cadence.health_first) {
                match health_step(&mut k, &maintenance, &cadence) {
                    Some(true) => continue,
                    Some(false) => {}
                    None => return ExitCode::from(5),
                }
            }
            let work = maintenance.turn(
                k.fs.pool_mut(),
                clock_get,
                now(),
                foreground,
                clock_get() >= cadence.next_history,
                || random_id().ok(),
            );
            for signal in maintenance.take_signals() {
                k.health.note(signal);
            }
            if work.is_err() || k.fs.pool().is_failed() {
                let _ = debug_write(log, "maintenance failed, stopping for a checked reopen");
                return ExitCode::from(5);
            }
            if work == Ok(true) {
                cadence.health_first = true;
                continue;
            }
            match health_step(&mut k, &maintenance, &cadence) {
                Some(true) => continue,
                Some(false) => {}
                None => return ExitCode::from(5),
            }
            let mono = clock_get();
            // Re-evaluate the ordinary UTC policy on provisioning, even if the
            // initial scan has finished. Dirty state still defers the cut.
            if maintenance.held(mono).is_none()
                && (std::mem::take(&mut k.home_created) || mono >= cadence.next_history)
            {
                let t = now();
                let more = k.fs.history_tick(&mut history, t, mono).unwrap_or(false);
                // Yield between decisions. Slow down on refusal and idle.
                cadence.next_history =
                    mono.saturating_add(if more { 250_000_000 } else { 60_000_000_000 });
            }
        }
    }
}

#[cfg(target_os = "sumi")]
pub use program::{PoolDisk, now};

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `kurafsd` runs only on Sumi; on the host its block adapter is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("kurafsd runs on Sumi");
}
