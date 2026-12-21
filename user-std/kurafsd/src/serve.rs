//! The serving loop (crate docs, items 3 to 6): one packet waited for, then the drain, the
//! drain's commit and its `SYNC` replies, one maintenance or health turn and the history cut;
//! on each tick the shown state fed to the pool alerts (K-I4); every exit 5 through [`fail`];
//! `STOP`'s last commit; the no-pool and stopped states (R96; 6J-4a); rescue mode (6J-4b); and
//! the early storage answers while the pool opens ([`Early`], 6J-5b; `starting.rs`).

use std::process::ExitCode;

use sumi_kurafs_serve::health::Dates;
use sumi_proto::Status;
use sumi_proto::dir;
use sumi_proto::storage::StorageReport;
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, Packet, SIG_PEER_CLOSED, WAIT_FOREVER, channel_create, clock_get, deadline_after,
    debug_format, debug_write, handle_close, port_create, port_wait, wait_async,
};

use crate::cadence::{Cadence, foreground_changes, health_step, hold};
use crate::conn::HeldRequest;
use crate::conn::{self, Kurafsd};
use crate::decide::sync_status;
use crate::maintenance::dispatch::Maintenance;
use crate::mount::{now, random_id};
use crate::open::OPENS_PER_APP;
use crate::report::Unmounted;
use crate::starting::{Starting, replay, to_serve};

/// The most packets taken without waiting after each one, before the commit.
const DRAIN: usize = 64;
/// The timer's port key (below the server's keys).
pub const KEY_TIMER: u64 = 1;
pub const KEY_LIFECYCLE: u64 = 2;
/// The key of the early server's stop ([`Early::finish`]: the main thread closed its end).
const KEY_STARTED: u64 = 3;
/// The early server's thread's stack: it serves only the start's few requests.
const EARLY_STACK: usize = 256 << 10;

/// The early storage answers (6J-5b; `starting.rs`, invariant K-R3): the server, made before
/// the pool opens, served by a thread of its own with `conn::Early` while the main thread opens
/// the pool, resumes a guarded purge and makes the homes; [`Early::finish`] stops the thread
/// and hands the server and what it took to the main thread. `STOP` is not watched meanwhile:
/// a `STOP` that comes while the pool opens is read once it is served (the start cannot be cut
/// short: the purge resume runs to its end).
pub struct Early {
    port: Handle,
    /// The main thread's end of the stop channel (closed to stop the thread).
    stop: Option<Handle>,
    thread: Option<std::thread::JoinHandle<Option<(Server, Starting<HeldRequest>)>>>,
    /// The server and its state, when no thread serves them (it could not be made).
    kept: Option<(Server, Starting<HeldRequest>)>,
}

impl Early {
    /// Makes the port and the server on `outgoing` and starts serving them (`rescue`: rescue
    /// mode's nodes alone). Exit 3 without a port or a server; a thread that cannot be made is
    /// logged, and the start then answers nothing until the pool is open, as before 6J-5b (the
    /// main thread keeps the server).
    pub fn start(log: Handle, outgoing: Handle, rescue: bool) -> Result<Early, ExitCode> {
        let Ok(port) = port_create() else {
            let _ = debug_write(log, "no port");
            return Err(ExitCode::from(3));
        };
        let Ok(mut server) = Server::with_allowance(port, outgoing, OPENS_PER_APP) else {
            let _ = debug_write(log, "cannot answer on the nodes");
            return Err(ExitCode::from(3));
        };
        server.set_log(log);
        let starting = Starting::new(rescue);
        let ends = channel_create().and_then(|(stop, watched)| {
            match wait_async(watched, SIG_PEER_CLOSED, port, KEY_STARTED) {
                Ok(()) => Ok((stop, watched)),
                Err(e) => {
                    let _ = handle_close(stop);
                    let _ = handle_close(watched);
                    Err(e)
                }
            }
        });
        let (stop, watched) = match ends {
            Ok(ends) => ends,
            Err(e) => {
                let _ = debug_format(log, format_args!("no early storage answers: {e:?}"));
                return Ok(Early {
                    port,
                    stop: None,
                    thread: None,
                    kept: Some((server, starting)),
                });
            }
        };
        // The thread takes both out of `shared` when it runs; a spawn that fails leaves them
        // there, for the main thread to serve once the pool is open.
        let shared = std::sync::Arc::new(std::sync::Mutex::new(Some((server, starting))));
        let theirs = std::sync::Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("kurafsd-early".into())
            .stack_size(EARLY_STACK)
            .spawn(move || {
                let taken = theirs.lock().ok().and_then(|mut s| s.take());
                let (mut server, starting) = taken?;
                let mut handler = conn::Early(starting);
                loop {
                    match port_wait(port, WAIT_FOREVER) {
                        Ok(p) if p.key == KEY_STARTED => break,
                        Ok(p) if server.owns(p.key) => server.dispatch(&p, &mut handler),
                        Ok(_) => {}
                        Err(e) => {
                            let _ = debug_format(log, format_args!("early answers: port {e:?}"));
                            break;
                        }
                    }
                }
                let _ = handle_close(watched);
                Some((server, handler.0))
            });
        match spawned {
            Ok(thread) => Ok(Early {
                port,
                stop: Some(stop),
                thread: Some(thread),
                kept: None,
            }),
            Err(e) => {
                let _ = handle_close(stop);
                let _ = handle_close(watched);
                let _ = debug_format(log, format_args!("no early storage answers: {e}"));
                let kept = shared.lock().ok().and_then(|mut s| s.take());
                Ok(Early {
                    port,
                    stop: None,
                    thread: None,
                    kept,
                })
            }
        }
    }

    /// Stops the early thread (after the request it is serving) and returns the port, the
    /// server and what the start took, to serve on from here.
    pub fn finish(mut self) -> Option<(Handle, Server, Starting<HeldRequest>)> {
        if let Some(stop) = self.stop.take() {
            let _ = handle_close(stop);
        }
        let got = match self.thread.take() {
            Some(thread) => thread.join().ok().flatten(),
            None => self.kept.take(),
        };
        got.map(|(server, starting)| (self.port, server, starting))
    }
}

/// Hands what the start took (`starting`) to `handler`, which serves from here
/// (`starting.rs`): each open offered again as it came, through the open flags it honours, and
/// a connection it refuses closed; then each held request of the connections it kept, in the
/// order they came, its reply written and `after` run (`kurafsd`'s pool adopts the storage
/// ends an `OpenStorage` opened); then the held nodes watched again (`Server::release`), so
/// that the opens waiting on them are served.
pub fn hand_over<H: Handler>(
    server: &mut Server,
    starting: Starting<HeldRequest>,
    handler: &mut H,
    mut after: impl FnMut(&mut Server, &mut H),
) {
    let (opens, held) = starting.into_parts();
    let honoured = handler.open_flags();
    let refused = replay(&opens, |o| {
        if let Some(status) = dir::open_refused(o.flags, honoured) {
            return Err(status);
        }
        handler.open(&OpenRequest {
            from: o.from,
            conn: o.conn,
            path: o.path,
            flags: o.flags,
            mode: o.mode,
            on_behalf_of: o.on_behalf_of,
        })
    });
    for &conn in &refused {
        server.close(conn, handler);
    }
    for (conn, mut request) in to_serve(held, &refused) {
        // The handler owns the handles from here (it keeps or closes them).
        let handles = std::mem::take(&mut request.handles);
        if let Some(reply) = handler.request(conn, &request.msg, &request.info, &handles) {
            server.send_reply(conn, reply, handler);
        }
        after(server, handler);
    }
    server.release(handler);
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

/// Every exit 5 while serving (crate docs, item 5): Stopped is recorded and every parked
/// `ALERT` wait answered with it (K-I4, `alert::fail`), then the exit code. The replies are
/// sent before the process ends, so a session hears that the pool stopped before its
/// connection dies.
fn fail(k: &mut Kurafsd, server: &mut Server) -> ExitCode {
    let utc = k.wall.stamp(now());
    let woken = crate::alert::fail(
        k.health.alerts_mut(),
        &mut k.alert_waiting,
        clock_get(),
        utc,
    );
    k.send_wakes(server, woken);
    ExitCode::from(5)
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
            fail(k, server)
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

/// The no-pool state (R96) and the stopped state (6J-4a), alike but for `report`: serves its
/// nodes with `conn::NoPool` until a `STOP` or the port fails (the storage report on a
/// storage connection, every other request `IO`; its supervisor's publish opens accepted, so
/// nothing hangs), from the server the start answered on (`early`).
pub fn serve_no_pool(log: Handle, early: Early, report: StorageReport) -> ExitCode {
    serve_plain(
        log,
        early,
        &mut conn::NoPool(Unmounted::new(report), Default::default()),
    )
}

/// Rescue mode (6J-4b; `rescue.rs`): the pool opened read-only with nothing replayed
/// (`mount::mount_rescue`) and served read-only with `conn::Rescue`, or, without one, the
/// rescue no-pool state (`Unmounted::rescue`), until a `STOP` or the port fails. Nothing is
/// committed on STOP. A confirmed source action alone can retire this
/// mount and briefly acquire the exclusive writer. The start answers `Pending` meanwhile (`early`).
///
/// After the mount, pool or not, the start's probe logs what the export disk's bay holds
/// (6K-1b, `export.rs`: opened once without `WRITE`, its size asked, closed); a mounted
/// pool's handler gets the export disk's admission, for that pool.
pub fn serve_rescue(log: Handle, early: Early, verifier: Option<Handle>) -> ExitCode {
    let mounted = crate::mount::mount_rescue(log);
    let _ = debug_write(log, &crate::export::probe_export());
    match mounted {
        Ok(served) => {
            let mut served = served.with_export(crate::export::open_export());
            if let Some(peer) = verifier {
                served.attach_verifier(peer);
            }
            let refused = served.source_refusals();
            let mut handler = conn::Rescue {
                active: Some(served),
                pending: None,
            };
            let exit = serve_plain(log, early, &mut handler);
            let changed = handler.active.is_none();
            drop(handler);
            // The counter covers read-only views. Do not describe a
            // confirmed action's separate writer as a write-free run.
            let line = if changed && refused() == 0 {
                "rescue close: action retired the mount, no writes through read-only views"
            } else if refused() == 0 {
                "rescue close: no source writes or flushes attempted"
            } else {
                "rescue close: source write or flush refused"
            };
            let _ = debug_write(log, line);
            exit
        }
        Err(report) => {
            if let Some(peer) = verifier {
                let _ = sumi_rt::handle_close(peer);
            }
            serve_plain(
                log,
                early,
                &mut conn::NoPool(Unmounted::rescue(report), Default::default()),
            )
        }
    }
}

/// What the plain loop asks of its handler besides requests (6K-1b): when to wake without a
/// packet, and the clock reaching it. Rescue tracks checks, password prompts and
/// export consent (`Served::deadline`, `Served::expire`).
trait Clocked {
    fn deadline(&self) -> Option<u64> {
        None
    }
    fn tick(&mut self, _now_ns: u64, _server: &mut Server, _log: Handle) {}
}

impl Clocked for conn::NoPool {
    fn deadline(&self) -> Option<u64> {
        self.1.deadline()
    }
    fn tick(&mut self, now_ns: u64, server: &mut Server, log: Handle) {
        if let Some((conn, bytes)) = self.1.dispatch(now_ns, |id| server.peer_open(id), log) {
            server.send_reply(
                conn,
                Reply {
                    bytes,
                    handles: Vec::new(),
                },
                self,
            );
        }
    }
}

impl Clocked for conn::Rescue {
    fn deadline(&self) -> Option<u64> {
        self.active.as_ref().and_then(|s| s.deadline())
    }
    fn tick(&mut self, now_ns: u64, server: &mut Server, log: Handle) {
        if let Some((conn, header, change)) = self.pending.take()
            && let Some(served) = self.active.take()
        {
            // The handler stays retired even on a lost reply. No tree
            // endpoint or previously approved operation can be reused.
            for id in served.tree_readers(conn) {
                server.close(id, self);
            }
            let bytes = served.transition(*change, header, || server.peer_open(conn), log);
            server.send_reply(
                conn,
                Reply {
                    bytes,
                    handles: Vec::new(),
                },
                self,
            );
        }
        if let Some(served) = self.active.as_mut() {
            served.expire(now_ns);
        }
    }
}

/// Serves `handler` with no timer, commit or maintenance until a `STOP` (exit 0) or the
/// port fails (exit 4): the no-pool, stopped and rescue states. The connections the start
/// took go to `handler` first ([`hand_over`]). The wait ends at the handler's deadline too,
/// and after each wake the handler is told the time ([`Clocked`]).
fn serve_plain(log: Handle, early: Early, handler: &mut (impl Handler + Clocked)) -> ExitCode {
    let Some((port, mut server, starting)) = early.finish() else {
        let _ = debug_write(log, "the early answers ended; cannot answer on the nodes");
        return ExitCode::from(3);
    };
    hand_over(&mut server, starting, handler, |_, _| {});
    let own = sumi_rt::lifecycle::take();
    if let Some(h) = own
        && sumi_rt::lifecycle::watch(h, port, KEY_LIFECYCLE).is_err()
    {
        return ExitCode::from(3);
    }
    loop {
        match port_wait(port, handler.deadline().unwrap_or(WAIT_FOREVER)) {
            Ok(packet) if stop_asked(own, port, &packet) => return ExitCode::SUCCESS,
            Ok(packet) if server.owns(packet.key) => server.dispatch(&packet, handler),
            Ok(_) | Err(sumi_rt::Error::TimedOut) => {}
            Err(e) => {
                let _ = debug_format(log, format_args!("port failed: {e:?}"));
                return ExitCode::from(4);
            }
        }
        handler.tick(clock_get(), &mut server, log);
    }
}

/// What the loop runs with besides the handler: its server, the maintenance scheduler, the
/// timer and the lifecycle channel.
pub struct Serving {
    pub server: Server,
    pub maintenance: Maintenance,
    pub cadence: Cadence,
    pub own: Option<Handle>,
}

/// The loop (crate docs, items 3 to 6), until a `STOP`, the test argument's stop or a failure.
pub fn run(mut k: Kurafsd, serving: Serving) -> ExitCode {
    let Serving {
        mut server,
        mut maintenance,
        mut cadence,
        own,
    } = serving;
    let port = cadence.port;
    let log = k.log;
    let mut history = sumi_kurafs::Cadence::default();
    loop {
        hold(&mut k, &mut maintenance);
        // The in-memory read-only warning, shown by the public state (6I-8).
        let wall = k.wall.stamp(now());
        k.health.observe(k.fs.pool(), wall);
        k.fs.set_read_only_warning(k.health.read_only().is_some());
        // The shown state feeds the pool alerts; the parked waits it answers are answered
        // (K-I4), dated by the validated clock. This runs at the top of every pass, so also
        // after the last pass's health turn, whose owner notice bumps raise no alert:
        // `alert::tick` asks the parked waits whenever `Alerts::changes` moved, never only when
        // an alert was raised.
        let state = k.fs.state();
        let woken = crate::alert::tick(
            k.health.alerts_mut(),
            &mut k.alert_waiting,
            &mut k.alert_seen,
            state,
            clock_get(),
            wall,
        );
        k.send_wakes(&mut server, woken);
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
        hold(&mut k, &mut maintenance);
        let held = maintenance.held(now_mono).is_some();
        let mut stop = None;
        let mut result: Result<(), Status> = Ok(());
        if !k.fs.pool().is_failed()
            && ((k.fs.commit_due(now()) && (changed || !held)) || (!syncs.is_empty() && changed))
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
            return fail(&mut k, &mut server);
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
                None => return fail(&mut k, &mut server),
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
            return fail(&mut k, &mut server);
        }
        if work == Ok(true) {
            cadence.health_first = true;
            continue;
        }
        match health_step(&mut k, &maintenance, &cadence) {
            Some(true) => continue,
            Some(false) => {}
            None => return fail(&mut k, &mut server),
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
