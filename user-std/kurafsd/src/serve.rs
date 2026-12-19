//! The serving loop (crate docs, items 3 to 6): one packet waited for, then the drain, the
//! drain's commit and its `SYNC` replies, one maintenance or health turn and the history cut;
//! on each tick the shown state fed to the pool alerts (K-I4); every exit 5 through [`fail`];
//! `STOP`'s last commit; the no-pool and stopped states (R96; 6J-4a); and rescue mode (6J-4b).

use std::process::ExitCode;

use sumi_kurafs_serve::health::Dates;
use sumi_proto::Status;
use sumi_proto::storage::StorageReport;
use sumi_rt::serve::{Reply, Server};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, Packet, WAIT_FOREVER, clock_get, deadline_after, debug_format, debug_write,
    port_create, port_wait,
};

use crate::cadence::{Cadence, foreground_changes, health_step, hold};
use crate::conn::{self, Kurafsd};
use crate::decide::sync_status;
use crate::maintenance::dispatch::Maintenance;
use crate::mount::{now, random_id};
use crate::open::OPENS_PER_APP;
use crate::report::Unmounted;

/// The most packets taken without waiting after each one, before the commit.
const DRAIN: usize = 64;
/// The timer's port key (below the server's keys).
pub const KEY_TIMER: u64 = 1;
pub const KEY_LIFECYCLE: u64 = 2;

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
/// nothing hangs).
pub fn serve_no_pool(log: Handle, outgoing: Handle, report: StorageReport) -> ExitCode {
    serve_plain(log, outgoing, &mut conn::NoPool(Unmounted::new(report)))
}

/// Rescue mode (6J-4b; `rescue.rs`): the pool opened read-only with nothing replayed
/// (`mount::mount_rescue`) and served read-only with `conn::Rescue`, or, without one, the
/// rescue no-pool state (`Unmounted::rescue`), until a `STOP` or the port fails. Nothing is
/// committed: a `STOP` exits 0 at once.
pub fn serve_rescue(log: Handle, outgoing: Handle) -> ExitCode {
    match crate::mount::mount_rescue(log) {
        Ok(served) => serve_plain(log, outgoing, &mut conn::Rescue(served)),
        Err(report) => serve_plain(log, outgoing, &mut conn::NoPool(Unmounted::rescue(report))),
    }
}

/// Serves `handler` with no timer, commit or maintenance until a `STOP` (exit 0) or the
/// port fails (exit 4): the no-pool, stopped and rescue states.
fn serve_plain(
    log: Handle,
    outgoing: Handle,
    handler: &mut impl sumi_rt::serve::Handler,
) -> ExitCode {
    let Ok(port) = port_create() else {
        let _ = debug_write(log, "no port");
        return ExitCode::from(3);
    };
    let Ok(mut server) = Server::with_allowance(port, outgoing, OPENS_PER_APP) else {
        let _ = debug_write(log, "cannot answer on the nodes");
        return ExitCode::from(3);
    };
    server.set_log(log);
    let own = sumi_rt::lifecycle::take();
    if let Some(h) = own
        && sumi_rt::lifecycle::watch(h, port, KEY_LIFECYCLE).is_err()
    {
        return ExitCode::from(3);
    }
    loop {
        match port_wait(port, WAIT_FOREVER) {
            Ok(packet) if stop_asked(own, port, &packet) => return ExitCode::SUCCESS,
            Ok(packet) if server.owns(packet.key) => server.dispatch(&packet, handler),
            Ok(_) => {}
            Err(e) => {
                let _ = debug_format(log, format_args!("port failed: {e:?}"));
                return ExitCode::from(4);
            }
        }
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
        hold(&k, &mut maintenance);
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
        hold(&k, &mut maintenance);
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
