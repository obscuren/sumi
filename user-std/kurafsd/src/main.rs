//! `kurafsd`, the Kura Filesystem service (phase 10 stage 3; KuraFS spec §5, §6, §7): `/home`,
//! `/etc` and `/var`, and since stage 4 `/usr`, `/applications`, and `/sys` and `/bin` (the
//! sealed volume `sys`, Task 7), from the Kura pool on `/dev/blk0`. The tree, the rule F1,
//! homes and the commit policy are `sumi-kurafs-serve`'s (host-tested); this binary holds the
//! wire (`conn.rs`, with its open path in `open.rs` and its pool alerts in `alert.rs`), the
//! shared versions (`versions.rs`), the block adapter (`blk.rs`), the start (`mount.rs`: the
//! clock, the pool's open and the homes), the loop (`serve.rs`) and its timing (`cadence.rs`:
//! the commit timer, the hold on background work and the health turns).
//!
//! 0. **Early answers** (6J-5b; `starting.rs`, `serve::Early`, invariant K-R3). Before
//!    anything else, a thread of its own serves the nodes while the start below runs: the
//!    supervisor's publish opens are taken, `StartupState` on a storage connection answers
//!    `Pending`, and everything else waits: the published nodes are held (their opens wait in
//!    their channels) and the storage connections' other requests are held in order (at most
//!    `starting::HELD_MAX`, past which `UNAVAILABLE`). So `init`'s storage ask keeps waiting
//!    through a slow start (a long guarded purge resume), on the first start as on a restart,
//!    and nothing reaches the pool before it is open. When the start ends the thread stops and
//!    its connections and held requests go to the handler that serves from then on (the pool,
//!    the no-pool or stopped state, rescue), and the held nodes are watched again.
//! 1. **Start.** Waits up to 4 s for the kernel's wall clock to be set, as `ramfsd` does: the
//!    times it gives files, asked for each time. Waits up to `BLK_WAIT_NS` for `/dev/blk0`
//!    (each try's reply waited for until then and no longer: `blk::BLK0_REPLY_FLOOR_NS`,
//!    unchanged by 6K-1b),
//!    opens it exclusively, finds the Kura partition and opens the last commit. Hardware
//!    write protection or `mount_read_only` forces a read-only open. It logs `pool on blk0 at
//!    commit {n}`. A read-write start first runs the purge guard replay (`purge::resume`).
//!    A sound pool that refuses writable admission (`OpenError::ReadOnly`: its quarantine
//!    ledger is full or its generation exhausted, or the excluded ranges leave no room for the
//!    next commit) is opened again read-only, once (`decide::Step::ReadOnly`; owner's choice
//!    2026-12-20): it logs `blk0: {why}; opening it read-only`, then `pool on blk0 at commit
//!    {n}, read-only`, and reports `Mounted(ReadOnly)` instead of a damaged pool.
//!    A start that gives no pool stays up without one, in one of two states served alike
//!    (6J-4a; `decide::classify`, `report.rs`): it answers every open below its nodes and
//!    every request `IO` (`conn::NoPool`; its supervisor's publish opens are accepted, so
//!    every mount stays bound and nothing hangs: `init` finds no second stage at once and
//!    starts nothing more, and the log screen, in front, shows the line), but for the storage
//!    report on a storage connection. **No pool** (rulings R73, R96): no `/dev/blk0` within
//!    the wait, a blank disk (no partition table), no Kura partition, no Kura pool or one of
//!    another version; there is no pool in RAM: it logs `no Kura pool on blk0 ({why});
//!    nothing to log in to until the rescue console`. **Stopped**: anything else, which may
//!    hide a pool that is there (a busy or refused `/dev/blk0`, a disk error, a damaged
//!    partition table, a damaged pool, no safe root, a purge guard that is not clear), and a
//!    pool whose installation record names no default system (KuraFS 6L-2b, owner ruling
//!    2026-12-19: `Stopped(NoDefaultSystem)`; the record is read before the guard replay and
//!    the open, `decide::before_open`, so such a pool is never written). A
//!    transient failure (the device not opened, a disk error, a guard replay that could not
//!    read) is first tried again from the device's open, `decide::OPEN_TRIES` (5) times in
//!    all, 100 ms after the first try and doubling (`decide::next_step`); then, or at once
//!    for a definite one, it logs `blk0: {why}; storage stopped ({cause}, {n} of 5 tries);
//!    nothing to log in to until the rescue console` once. Before 6J-4a it exited with 5
//!    and its restart tried again.
//!    **The system** (KuraFS 6L-2b, `system.rs`, invariant K-L2). Right after the pool's open
//!    it chooses, once, the sealed system `/sys` and `/bin` serve, from the installation
//!    record and never by the name `sys`: the boot's first start consumes an armed trial and
//!    serves it (else the default) and records its choice in `init`'s boot latch
//!    (`boot_latch`, `sumi_proto::storage::latch`); a restart within the boot serves the
//!    latched system again and consumes nothing. An empty latch is first proved writable (a
//!    write of zeros); one that is not counts as none, and no trial is consumed. A record
//!    with no default is stopped before the open (above); if one reaches the open anyway it
//!    is stopped there (`system::unservable`), before anything is chosen, made or served. A
//!    selected system that is missing or unusable serves nothing as `/sys` (`no system
//!    served as /sys: …`): the `sys` and `bin` publish opens are refused, the rest of the
//!    tree is served, `init` reads NoSystem, and the serving line drops `/sys /bin`.
//! 2. **Made at start,** on a writable pool only.
//!    **Homes.** Every missing home of root and of each person in the `etc` volume's `passwd`
//!    (never `/boot`'s since KuraFS 6M-2: with none, no home) is made, with the skeleton: the
//!    start files from `/boot/share/skel` and an empty `applications` (`skeleton`,
//!    `Fs::homes_from`). `homes made: {m}` when it made any, nothing when every home is there.
//!    A home that is there is not changed.
//!    **The certificate folders** (phase 12 part B), after the homes: `/etc/certs`,
//!    `/etc/certs/trusted` and `/etc/certs/blocked`, root's and 0755, where they are missing
//!    (`Fs::certificate_folders`; nothing that is there is changed). No line when they are made.
//!    A failure is logged, `certificate folders: {why}`, and the start goes on.
//! 3. **Serving.** Its supervisor publishes the nodes `sys`, `bin`, `usr`, `applications`,
//!    `home`, `etc`, `var` (the tree; each but `home` and `bin` a volume's root, `sys` the
//!    served system's (item 1) and `bin` its directory `bin`, so `/bin/x` and `/sys/bin/x` are one
//!    file; without a served system or that directory, as in a pool with an empty system, the
//!    node's open is refused with `NOT_FOUND` and the rest is served), `admin` (`/admin/homes`, the homes protocol, unchanged from `ramfsd`'s:
//!    phase 7.6) and `storage` (`/admin/kurafs-storage`, Task 11, only in `init`'s view): on
//!    it, `StartupState` answers the storage report (6J-4a: `Mounted` with the shown public
//!    state, `report::mounted`), and `init` sends `OpenStorage { name }` with the server end
//!    of a new channel for each service with `storage = own`; `kurafsd` makes the `Service` volume `service/NAME`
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
//!    charged to one of two quotas `kurafsd` makes on its own job at start (the served
//!    system's, item 1, and every other volume's), never to the asker; when that budget has no room it is `ramfsd`'s copy
//!    on the asker's quota (R59), so a start never fails for lack of it. `GET_SLICE` answers
//!    the shared version of a file of the served system the asker may read, and `UNSUPPORTED` off it or
//!    without budget room. Both need the code authority. These memory charges
//!    are independent of Kura's persistent home limits. `GET_VMO` is `UNSUPPORTED`.
//!    Each client app may hold `OPENS_PER_APP` (256) connections, `ramfsd`'s 64 four times
//!    over: one costs at most `CONN_COST_MAX` bytes of heap, measured on the host (`open.rs`,
//!    item 7, with the `ALERT` wait it may park); the 257th open is refused with the
//!    allowance's `NoMemory`. **Pool alerts** (6I-11b, owner rulings 2026-12-19 (a) and
//!    "Admins only"; K-I4, `alert.rs`): `ALERT` is taken on `NOTICE`'s connections with its
//!    checks (a stamped sender's own connection on `/home` itself); a wait with nothing new is
//!    parked as a deferred reply (one per connection, `alert::PARKED_PER_UID` per uid, else
//!    `BUSY`) and dropped when its connection closes. The stamp also decides the audience
//!    (`admins.rs`): sessions `privd`'s `kura.maintenance` rule matches (read once at start
//!    from `/boot/etc/policy.conf`; unreadable means nobody) get Damage alerts, every other
//!    session the state alerts only. On each loop tick the shown public state (`Fs::state`,
//!    with the read-only warning) and the validated wall time feed the run's `Alerts` (one
//!    random instance per audience at start, `alert::instances`), and when the source changed
//!    every parked wait it can answer is answered, including during an approval hold.
//! 4. **Commits** (plan "Commit cadence"). The loop waits on its port, then drains it (at most
//!    `DRAIN` more packets without waiting), then commits if a commit is due
//!    (`Fs::commit_due`: changes `COMMIT_INTERVAL_NS` old, `BATCH_OPS` calls, or
//!    `DIRTY_COMMIT_BLOCKS`) or a `SYNC` came: every `SYNC` drained is answered with that one
//!    commit's result (none needed when nothing changed), and `IO` whenever the pool has
//!    failed (`decide::sync_status`: what was written may be lost). A timer is armed at
//!    `Fs::next_commit_at` or the earliest pending maintenance deadline. All of these are on
//!    the monotonic clock, which `Fs::tick` gets before each packet: the wall clock can be set
//!    at any moment and only dates what is stored.
//!    After the drain's replies, one maintenance turn may run. A due
//!    repair takes priority over scrub and conversion. No worker runs
//!    after a stop request or a failed commit. While a connection holds an
//!    unconsumed, unexpired approval (any action, KuraFS 6G-R), no maintenance
//!    turn, history cut, health turn or background-only commit runs, within the
//!    hold budget (K-I2); the timer wakes at its expiry.
//! 5. **Failure** (§7.4). A pool that failed (a failed commit, `commit {n} failed: {error}`, or
//!    a disk error or `Gone` in any call: library rule) is logged; the replies already made are
//!    sent, and it exits with 5. Every exit 5 while serving (a failed pool, maintenance or
//!    health turn, a failed last commit) goes through `serve::fail`: the Stopped alert is
//!    recorded and every parked `ALERT` wait answered with it first (K-I4). `restart = always`
//!    reopens the pool at its last commit; clients' connections die with the process
//!    (`PEER_CLOSED`).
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
//! **The test arguments** (`decide::test_args`, each at most once, in any order; never with
//! `rescue`):
//! - `exit_after_commit N` (ruling R62; the `kura` boot only): it exits with 0 right after its
//!   N-th client sync commit (`stopping after commit {n} (test)`), armed only when the start made no
//!   home and no certificate folder, and the marker file `var/state/kurafsd/test-exit` is
//!   absent; it makes that marker in the change set of that N-th commit, so a restarted
//!   instance never stops again.
//! - `commit_interval_s N` (shutdown Task 7; the shutdown boots): changes are committed N
//!   seconds old instead of `COMMIT_INTERVAL_NS`'s 5 (`Fs::set_commit_interval`), so only the
//!   last commit on `STOP` writes what the boot wrote.
//! - `mount_read_only`, a word alone (6I-10; the guest evidence of row I07): the pool is
//!   opened `ReadOnly` (no maintenance recovery is resumed: a pool that needs one does not
//!   open), `pool on blk0 at commit {n}, read-only`. Every change is refused.
//!
//! **Rescue mode** (`rescue`, a word alone, and no test argument with it; 6J-4b,
//! `decide::start_args`, `rescue.rs`): for the rescue console. `/dev/blk0` is opened without
//! `WRITE`, below a disk that refuses every write and flush, and the pool read-only with no
//! purge guard replay, no purge resume, no repair, no maintenance and no commit; a guard that
//! is not clear keeps the pool closed (`Stopped(ActiveGuard)`). It makes no home and no
//! certificate folder, reads no policy, keeps no versions and raises no alert. Its supervisor
//! may publish only the tree's nodes and `storage` (no `admin`, no `control`). Every tree connection
//! refuses file changes with `ACCESS_DENIED`. A storage connection opens no volume. On a storage
//! connection `StartupState` answers the class and `kura::rescue::GetStatus` the rescue status
//! (class, pool UUID and commit, mounted read-only). A confirmed change to an installed
//! system retires the mount before exclusive access. Without a pool, only the `Blank`
//! report can expose the separate installer service to the local menu. That report
//! grants no write permission. See `rescue/blank.rs` for target proof and publication.
//! `init` starts the service from the rescue stage
//! (6J-5, `/boot/etc/rescue.conf`: a service entry of its own with `args = rescue`). Its start
//! answers `Pending` too (item 0).
//!
//! **A read-only mount** keeps its health findings in memory only (owner ruling 2026-12-19
//! (b), design Q10): right after the open `Fs::observe_read_only_mount` opts in, so reads
//! record evidence for the owners' `kura status PATH` and the administrator's report, which
//! says they are lost at unmount. Nothing is queued or written: the maintenance scheduler
//! runs no scrub, repair or conversion on a read-only mount and never wakes for one, and
//! health turns wait for a writable pool, as before.
//!
//! Exit codes: 0 the test argument's stop, or a `STOP`; 1 a bootstrap handle is missing; 2 a
//! bad argument; 3 no port, timer or server; 4 the port failed; 5 the pool failed after it
//! opened (while serving, or making the homes or folders at start), or the last commit failed.
//! A pool that did not open is no exit (item 1).

#[cfg(any(test, target_os = "sumi"))]
mod admins;
#[cfg(any(test, target_os = "sumi"))]
mod alert;
mod blk;
#[cfg(target_os = "sumi")]
mod cadence;
mod cloning;
#[cfg(target_os = "sumi")]
mod conn;
mod decide;
#[cfg(target_os = "sumi")]
mod device;
#[cfg(any(test, target_os = "sumi"))]
mod export;
#[cfg(any(test, target_os = "sumi"))]
mod install;
mod maintenance;
#[cfg(target_os = "sumi")]
mod mount;
mod open;
#[cfg(any(test, target_os = "sumi"))]
mod report;
#[cfg(any(test, target_os = "sumi"))]
mod rescue;
#[cfg(any(test, target_os = "sumi"))]
mod rewind_view;
#[cfg(target_os = "sumi")]
mod serve;
#[cfg(any(test, target_os = "sumi"))]
mod starting;
#[cfg(any(test, target_os = "sumi"))]
mod system;
mod versions;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    use std::collections::BTreeMap;
    use std::process::ExitCode;

    use sumi_kurafs_serve::health::Health;
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{bootstrap, clock_get, debug_format, debug_write, timer_create};

    use crate::cadence::Cadence;
    use crate::conn::Kurafsd;
    use crate::decide::{Start, TestArgs, start_args};
    use crate::maintenance::dispatch::Maintenance;
    use crate::mount::{
        TEST_MARKER, certificate_folders, homes, mount, now, pool_file, wait_for_clock,
    };
    use crate::serve::{
        Early, KEY_LIFECYCLE, Serving, hand_over, run, serve_no_pool, serve_rescue,
    };
    use crate::versions::VersionStore;

    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let Some(outgoing) = boot.take("outgoing") else {
        let _ = debug_write(log, "a bootstrap handle is missing");
        return ExitCode::from(1);
    };
    let code = boot.take("code_authority");
    // The boot latch (6L-2b, `system.rs`): `init` lends it to every normal start.
    let latch = boot.take(sumi_proto::storage::latch::BOOT_LATCH);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let start = match start_args(&args) {
        Ok(start) => start,
        Err(why) => {
            let _ = debug_format(log, format_args!("{why}; not starting"));
            return ExitCode::from(2);
        }
    };
    // The storage node answers `Pending` from here until the start ends (6J-5b, item 1).
    let early = match Early::start(log, outgoing, matches!(start, Start::Rescue)) {
        Ok(early) => early,
        Err(code) => return code,
    };
    wait_for_clock(log);
    let TestArgs {
        exit_after_commit: exit_after,
        commit_interval_ns,
        mount_read_only,
    } = match start {
        Start::Normal(a) => a,
        // Rescue mode (6J-4b): nothing of the normal start below runs.
        Start::Rescue => {
            return serve_rescue(log, early, boot.take(sumi_proto::rescue::VERIFY_PORT));
        }
    };
    let mut fs = match mount(log, mount_read_only) {
        Ok(fs) => fs,
        Err(report) => return serve_no_pool(log, early, report),
    };
    // A pool that cannot be served at all (owner ruling 2026-12-19, KuraFS 6L-2b): stopped
    // before its open by `decide::before_open`; one that reached the open anyway is stopped
    // here, before anything is chosen, made or served (`system::unservable`).
    if let Some(why) = system::unservable(fs.pool()) {
        let report = sumi_proto::storage::StorageReport::Stopped(
            sumi_proto::storage::StopCause::NoDefaultSystem,
        );
        let _ = debug_format(
            log,
            format_args!(
                "blk0: pool: {why}; storage stopped (no default system, after the open); \
                 nothing to log in to until the rescue console"
            ),
        );
        drop(fs);
        if let Some(h) = latch {
            let _ = sumi_rt::handle_close(h);
        }
        return serve_no_pool(log, early, report);
    }
    if let Some(ns) = commit_interval_ns {
        fs.set_commit_interval(ns);
    }
    // The system `/sys` serves (6L-2b): chosen once, after the open and before anything is
    // published (the publish opens wait in the early window until `hand_over`).
    let Some(system) = serve_system(log, &mut fs, latch) else {
        return ExitCode::from(3);
    };
    let (skel, made) = match homes(&mut fs, log) {
        Ok(got) => got,
        Err(code) => return code,
    };
    let folders = match certificate_folders(&mut fs, log) {
        Ok(changed) => changed,
        Err(code) => return code,
    };
    let marked = pool_file(&mut fs, "var", &TEST_MARKER).is_some();
    let exit_after = exit_after.filter(|_| made == 0 && !folders && !marked);
    let Some((port, mut server, starting)) = early.finish() else {
        let _ = debug_write(
            log,
            "the early answers ended; cannot serve /home, /etc and /var",
        );
        return ExitCode::from(3);
    };
    let Ok(timer) = timer_create() else {
        let _ = debug_write(log, "no timer");
        return ExitCode::from(3);
    };
    let _ = debug_write(log, system::serving_line(system));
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
    let maintenance = Maintenance::new(fs.pool(), clock_get(), now());
    // This run's pool alert instances, one per audience (K-I4): random, never zero.
    let mut random = [0u8; 16];
    let random = sumi_rt::random_get(&mut random).ok().map(|()| random);
    if random.is_none() {
        let _ = debug_write(
            log,
            "no randomness for the alert instances; using the clock",
        );
    }
    let health = Health::new(fs.pool(), alert::instances(random, clock_get()));
    let admins = crate::mount::admins(&mut fs, log);
    let mut k = Kurafsd {
        recovery_task: None,
        log,
        fs,
        skel,
        conns: BTreeMap::new(),
        code,
        versions,
        waiting: BTreeMap::new(),
        alert_waiting: alert::parked(),
        alert_seen: 0,
        admins,
        home_created: false,
        syncs: Vec::new(),
        stages: BTreeMap::new(),
        copies: Default::default(),
        adopting: Vec::new(),
        wall: maintenance.wall(),
        checks: Default::default(),
        health,
        hold_budget: maintenance.budget().clone(),
    };
    // What the start took (6J-5b): the storage node, `init`'s storage connections and their
    // held requests (each `OpenStorage` adopted as after a packet) and the held published
    // nodes, now served by the pool.
    hand_over(&mut server, starting, &mut k, |server, k| {
        k.adopt_storage(server)
    });
    let cadence = Cadence {
        port,
        timer,
        armed: None,
        next_history: clock_get(),
        watched: false,
        exit_after,
        commits: 0,
        health_first: false,
    };
    let serving = Serving {
        server,
        maintenance,
        cadence,
        own,
    };
    run(k, serving)
}

/// The system this start serves as `/sys` (item 1, `system.rs`, KuraFS 6L-2b): the boot latch
/// read (none, unreadable, or empty and not writable: no trial, the default,
/// `system::latch_to_use`), the choice made and given to `fs`, the choice recorded in the
/// latch when this is the boot's first, and the lines logged. The latch is closed after:
/// init retains its own handle. Return `None` if the trial cannot be recorded,
/// otherwise whether the sealed system is served.
#[cfg(target_os = "sumi")]
fn serve_system(
    log: sumi_rt::Handle,
    fs: &mut sumi_kurafs_serve::Fs<crate::mount::PoolDisk>,
    latch: Option<sumi_rt::Handle>,
) -> Option<bool> {
    use sumi_proto::storage::latch::LATCH_LEN;
    use sumi_rt::{debug_write, handle_close, vmo_read, vmo_write};

    let read = latch.map(|h| {
        let mut bytes = [0u8; LATCH_LEN];
        vmo_read(h, 0, &mut bytes).map(|()| bytes)
    });
    let (held, line) = system::latch_to_use(read, || match latch {
        Some(h) => vmo_write(h, 0, &[0u8; LATCH_LEN]),
        None => Ok(()),
    });
    if let Some(line) = line {
        let _ = debug_write(log, &line);
    }
    let (record, lines) = system::start_system(fs, held);
    for line in &lines {
        let _ = debug_write(log, line);
    }
    if let Some(h) = latch {
        let safe = record.is_none_or(|bytes| {
            system::record_choice(
                &bytes,
                |b| vmo_write(h, 0, b),
                |s| {
                    let _ = debug_write(log, s);
                },
            )
        });
        let _ = handle_close(h);
        if !safe {
            return None;
        }
    }
    Some(fs.served_system().is_some())
}

/// `kurafsd` runs only on Sumi; on the host its block adapter is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("kurafsd runs on Sumi");
}
