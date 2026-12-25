//! Disposable launcher. The private control connection stays in this
//! process. The only process in a launch job receives a separate basic end.
use std::os::sumi::handle::{FromRawHandle, OwnedHandle};
use std::os::sumi::process::{ChildExt, CommandExt};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use sumi_abi::{JOB_NEW_APP, JOB_RIGHTS, JobLimits, PROCESS_RUNNING};
use sumi_proto::window::fixture::*;
use sumi_proto::{Header, OK, window::*};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, bootstrap,
    call, channel_create, channel_read, channel_write, deadline_after, debug_format, debug_write,
    handle_close, handle_duplicate, job_create, job_kill, job_list, job_usage, ns, port_create,
    port_wait, process_info, quota_create, wait_async, wait_one,
};
// Only the deferred-close fault keeps this disposable controller alive
// across loss of its launch channel. Set before publishing readiness.
static LOSS_PENDING: AtomicBool = AtomicBool::new(false);
/// The one that never reads has to live as long as the sheet moves over it.
static SHEET_RUNS: AtomicBool = AtomicBool::new(false);
const TIMEOUT: u64 = 8_000_000_000;
fn owned(h: Handle) -> OwnedHandle {
    // SAFETY: all callers give a fresh handle or move their last reference.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}
struct Job(Handle);
impl Drop for Job {
    fn drop(&mut self) {
        let _ = job_kill(self.0);
        let _ = handle_close(self.0);
    }
}

fn command(conn: Handle, op: u32, b: Binding, handles: &mut [Handle]) -> Result<Binding, Error> {
    let mut req = b.encode(Header::new(op));
    let mut buf = [0; 64];
    let info = call(
        conn,
        &mut req,
        &[],
        &mut buf,
        handles,
        deadline_after(TIMEOUT),
    )?;
    let msg = &buf[..info.bytes as usize];
    let header = Header::decode(msg).map_err(|_| Error::Invalid)?;
    if header.ordinal != op || header.status != OK || info.handles as usize != handles.len() {
        return Err(Error::Invalid);
    }
    Binding::decode(msg).map_err(|_| Error::Invalid)
}

fn is_sheet(mode: u32) -> bool {
    matches!(mode, SHEET | SHEET_HANGS | SHEET_AGAIN)
}
/// What `appd` says when the screen is locked, and when it is not any more.
fn lock(conn: Handle, b: Binding, on: bool) -> Result<(), Error> {
    let mut msg = locked(b, on);
    let mut buf = [0; 64];
    let info = call(
        conn,
        &mut msg,
        &[],
        &mut buf,
        &mut [],
        deadline_after(TIMEOUT),
    )?;
    let header = Header::decode(&buf[..info.bytes as usize]).map_err(|_| Error::Invalid)?;
    if header.ordinal != LOCKED || header.status != OK {
        return Err(Error::Invalid);
    }
    Ok(())
}

fn launch(
    log: Handle,
    view: Handle,
    parent: Handle,
    port: Handle,
    base: Binding,
    mode: u32,
    previous: &std::sync::Mutex<Option<Binding>>,
) -> Result<(), Error> {
    let (leaf, _) =
        ns::open(view, BASIC, 0, deadline_after(TIMEOUT)).map_err(|_| Error::AccessDenied)?;
    let _leaf = owned(leaf);
    // Each worker is the sole reader for its own request/reply channel.
    // The main controller receives only launch events.
    let control = leaf;
    wait_async(control, SIG_PEER_CLOSED, port, 2)?;
    let kill = matches!(mode, KILL_READ | KILL_SUBMITTED);
    let mut handle = [Handle(0); 2];
    let take = if is_sheet(mode) { TAKE_SHEET } else { TAKE };
    let reserved = command(leaf, take, base, &mut handle[..if kill { 2 } else { 1 }])?;
    let _barrier = kill.then(|| owned(handle[1]));
    let endpoint = owned(handle[0]);
    // A real first Hello from the wrong process must leave the reservation intact.
    let mut hello = [0; 64];
    let n = Hello {
        major: MAJOR,
        minor: MINOR,
        features: FEATURES,
    }
    .encode(&mut hello)
    .unwrap();
    let mut buf = [0; 128];
    let info = call(
        handle[0],
        &mut hello[..n],
        &[],
        &mut buf,
        &mut [],
        deadline_after(TIMEOUT),
    )?;
    if Header::decode(&buf[..info.bytes as usize]).unwrap().status
        != sumi_proto::from_error(Error::AccessDenied)
    {
        return Err(Error::Invalid);
    }
    let _ = debug_write(log, "unauthorised first Hello refused");
    let limits = JobLimits {
        frames: 4824,
        kernel_bytes: 4 << 20,
        processes: 1,
        threads: 2,
        max_priority: 16,
        ..JobLimits::UNLIMITED
    };
    let job = Job(job_create(parent, &limits, JOB_NEW_APP)?);
    let narrow = owned(
        ns::derive(view, &[], &[], quota_create(64)?, deadline_after(TIMEOUT))
            .map_err(|_| Error::AccessDenied)?,
    );
    let (report, child_end) = channel_create()?;
    let _report = owned(report);
    let mut child = Command::new(if mode == GALLERY {
        "/boot/bin/gallery"
    } else {
        "/boot/bin/windowprobe"
    })
    .current_dir("/")
    .env_clear()
    .session(None)
    .terminal(0)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .handle("ns", narrow)
    .handle("window", endpoint)
    .handle("report", owned(child_end))
    .job(owned(handle_duplicate(job.0, JOB_RIGHTS)?))
    .spawn()
    .map_err(|e| {
        let _ = debug_format(log, format_args!("spawn failed {e}"));
        Error::Invalid
    })?;
    let proc = Handle(child.process());
    wait_async(proc, SIG_EXITED, port, 1)?;
    let mut pids = [0; 2];
    if job_list(job.0, &mut pids)? != 1 {
        return Err(Error::Invalid);
    }
    let p = process_info(job.0, pids[0])?;
    if p.pid != pids[0]
        || p.state != PROCESS_RUNNING
        || p.pid == 0
        || p.app == 0
        || !matches!(wait_one(proc, SIG_EXITED, 0), Err(Error::TimedOut))
    {
        return Err(Error::Invalid);
    }
    let binding = Binding {
        pid: p.pid,
        app: p.app,
        uid: p.uid,
        ..reserved
    };
    if mode == EARLY {
        job_kill(job.0)?;
        if port_wait(port, deadline_after(TIMEOUT))?.key != 1 {
            return Err(Error::Invalid);
        }
        child.wait().map_err(|_| Error::Invalid)?;
        command(control, EXIT, reserved, &mut [])?;
        let _ = debug_write(log, "pre-registration exit cleared");
        return Ok(());
    }
    command(control, BIND, binding, &mut [])?;
    let old = *previous.lock().unwrap();
    if let Some(old) = old {
        let mut req = old.encode(Header::new(EXIT));
        let info = call(
            control,
            &mut req,
            &[],
            &mut buf,
            &mut [],
            deadline_after(TIMEOUT),
        )?;
        if Header::decode(&buf[..info.bytes as usize])
            .map_err(|_| Error::Invalid)?
            .status
            != sumi_proto::NOT_FOUND
        {
            return Err(Error::Invalid);
        }
        let _ = debug_write(log, "late exit ignored");
    }
    let gate = match mode {
        GALLERY => 12,
        PET => 10,
        TILER => 11,
        START_FULLSCREEN => 9,
        ALPHA => 8,
        PRESSURE => 6,
        WEDGED => 7,
        WEDGED_BARE => 13,
        SHEET => 14,
        SHEET_HANGS => 15,
        SHEET_AGAIN => 16,
        DELEGATE | REMEMBERED => 4,
        SLOW => 5,
        TRANSFER => 2,
        HOLD => 3,
        _ => 1,
    };
    channel_write(report, &[gate], &[])?;
    for _ in 0..2 {
        wait_one(
            report,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(TIMEOUT),
        )?;
        let mut info = MsgInfo::default();
        channel_read(report, &mut buf, &mut [], &mut info)?;
        if !binding.matches(&info.stamp) {
            return Err(Error::AccessDenied);
        }
        let text = std::str::from_utf8(&buf[..info.bytes as usize]).map_err(|_| Error::Invalid)?;
        let _ = debug_format(log, format_args!("child {} {text}", p.pid));
    }
    let _ = debug_format(
        log,
        format_args!(
            "authorised launch {} pid {} app {} uid {}",
            binding.launch, p.pid, p.app, p.uid
        ),
    );
    let mut held = None;
    if mode == TRANSFER || mode == HOLD {
        wait_one(
            report,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(TIMEOUT),
        )?;
        let mut info = MsgInfo::default();
        let mut ends = [Handle(0); 2];
        channel_read(report, &mut buf, &mut ends, &mut info)?;
        if info.handles != 2 || !binding.matches(&info.stamp) {
            return Err(Error::AccessDenied);
        }
        let session = owned(ends[0]);
        let surface = owned(ends[1]);
        if mode == TRANSFER {
            // The helper has no control or report endpoint. Keep the original
            // process alive until the helper has proved sender rejection.
            let helper_job = Job(job_create(parent, &limits, JOB_NEW_APP)?);
            let ns = owned(
                ns::derive(view, &[], &[], quota_create(64)?, deadline_after(TIMEOUT))
                    .map_err(|_| Error::AccessDenied)?,
            );
            let mut helper = Command::new("/boot/bin/windowprobe")
                .arg("helper")
                .current_dir("/")
                .env_clear()
                .session(None)
                .terminal(0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .handle("ns", ns)
                .handle("window", surface)
                .job(owned(handle_duplicate(helper_job.0, JOB_RIGHTS)?))
                .spawn()
                .map_err(|_| Error::Invalid)?;
            wait_one(
                Handle(helper.process()),
                SIG_EXITED,
                deadline_after(TIMEOUT),
            )?;
            if !helper.wait().map_err(|_| Error::Invalid)?.success()
                || !matches!(wait_one(proc, SIG_EXITED, 0), Err(Error::TimedOut))
            {
                return Err(Error::Invalid);
            }
            channel_write(report, &[1], &[])?;
            let _ = debug_write(log, "transferred helper refused with owner alive");
        } else {
            held = Some((session, surface, ends));
        }
    }
    let mut loss = false;
    // Its connection is closed, so there is nothing to give back.
    let mut lost = false;
    if kill {
        let h = handle[1];
        wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(TIMEOUT))?;
        let mut bytes = [0; 52];
        let mut info = MsgInfo::default();
        channel_read(h, &mut bytes, &mut [], &mut info)?;
        if info.bytes != 52 || bytes != binding.encode(Header::new(mode)) {
            return Err(Error::Invalid);
        }
        job_kill(job.0)?;
        if port_wait(port, deadline_after(TIMEOUT))?.key != 1 {
            return Err(Error::Invalid);
        }
        // Record death before releasing the compositor to expose its sibling.
        let _ = debug_write(
            log,
            if mode == KILL_READ {
                "killed before first read"
            } else {
                "killed with submission outstanding"
            },
        );
        channel_write(h, &bytes, &[])?;
    } else if mode == SHEET_HANGS {
        wait_one(
            report,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(TIMEOUT),
        )?;
        let mut info = MsgInfo::default();
        channel_read(report, &mut buf, &mut [], &mut info)?;
        if !binding.matches(&info.stamp)
            || &buf[..info.bytes as usize] != b"sheet hangs from now on"
        {
            return Err(Error::Invalid);
        }
        let _ = debug_write(log, "hung sheet has the key");
        // `windowd` closes this connection, and by that a broker hears of it.
        if port_wait(port, deadline_after(TIMEOUT))?.key != 2 {
            return Err(Error::Invalid);
        }
        let _ = debug_write(log, "hung sheet lost its place");
        lost = true;
        job_kill(job.0)?;
        if port_wait(port, deadline_after(TIMEOUT))?.key != 1 {
            return Err(Error::Invalid);
        }
    } else if matches!(mode, WEDGED | WEDGED_BARE) {
        wait_one(
            report,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(TIMEOUT),
        )?;
        let mut info = MsgInfo::default();
        channel_read(report, &mut buf, &mut [], &mut info)?;
        let (expected, ready): (&[u8], &str) = if mode == WEDGED_BARE {
            (b"wedged bare", "frameless reader mapped")
        } else {
            (b"wedged", "wedged reader mapped")
        };
        if !binding.matches(&info.stamp) || &buf[..info.bytes as usize] != expected {
            return Err(Error::Invalid);
        }
        let _ = debug_write(log, ready);
        // The framed probe must survive the title drag into exact overlap
        // and the subsequent reader timeout. The runner still requires
        // windowd to retire the reader before this independent cleanup.
        let lifetime = if mode == WEDGED {
            5_000_000_000
        } else {
            3_000_000_000
        };
        let mut wait = lifetime;
        loop {
            if !matches!(port_wait(port, deadline_after(wait)), Err(Error::TimedOut)) {
                return Err(Error::Invalid);
            }
            if !SHEET_RUNS.load(Ordering::Acquire) {
                break;
            }
            wait = 100_000_000;
        }
        if mode == WEDGED_BARE {
            let _ = debug_write(log, "stopping frameless reader");
        }
        job_kill(job.0)?;
        if port_wait(port, deadline_after(TIMEOUT))?.key != 1 {
            return Err(Error::Invalid);
        }
    } else if matches!(
        mode,
        GALLERY
            | LAUNCH
            | DELEGATE
            | SLOW
            | PRESSURE
            | ALPHA
            | START_FULLSCREEN
            | REMEMBERED
            | PET
            | TILER
            | SHEET
            | SHEET_AGAIN
    ) {
        loss = supervise_client(log, report, port, control, binding, mode, job.0)?;
        if loss {
            wait_one(control, SIG_PEER_CLOSED, deadline_after(TIMEOUT))?;
            if !matches!(wait_one(proc, SIG_EXITED, 0), Err(Error::TimedOut)) {
                return Err(Error::Invalid);
            }
            job_kill(job.0)?;
            wait_one(proc, SIG_EXITED, deadline_after(TIMEOUT))?;
        }
    } else if port_wait(port, deadline_after(TIMEOUT))?.key != 1 {
        return Err(Error::PeerClosed);
    }
    let status = child.wait().map_err(|_| Error::Invalid)?;
    if let Some((_, _, ends)) = &held {
        let charged = job_usage(job.0)?.frames;
        let _ = debug_format(
            log,
            format_args!("charges before revocation {charged} frames"),
        );
        if charged < 2 * 141 {
            return Err(Error::Invalid);
        }
        for h in ends {
            if !matches!(wait_one(*h, SIG_PEER_CLOSED, 0), Err(Error::TimedOut)) {
                return Err(Error::Invalid);
            }
        }
    }
    if !loss && !lost {
        command(control, EXIT, binding, &mut [])?;
        *previous.lock().unwrap() = Some(binding);
    }
    if let Some((_, _, ends)) = &held {
        for h in ends {
            wait_one(*h, SIG_PEER_CLOSED, deadline_after(TIMEOUT))?;
        }
        let _ = debug_write(log, "death revoked both held endpoints");
    }
    // wait() caches the exit status. Drop its process and control
    // handles before measuring charges still retained by other parties.
    drop(child);
    // Exit signalling can precede reclamation on another CPU. Use the
    // supervisor's one-second drain bound and require the exact zero state.
    let until = deadline_after(1_000_000_000);
    let usage = loop {
        let u = job_usage(job.0)?;
        if u.frames == 0 && u.kernel_bytes == 0 && u.processes == 0 && u.threads == 0 {
            break u;
        }
        if sumi_rt::clock_get() >= until {
            let _ = debug_format(
                log,
                format_args!(
                    "job did not drain pid {} frames={} bytes={} processes={} threads={}",
                    p.pid, u.frames, u.kernel_bytes, u.processes, u.threads
                ),
            );
            return Err(Error::TimedOut);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    if status.success() == (kill || loss || lost || matches!(mode, WEDGED | WEDGED_BARE)) {
        let _ = debug_format(
            log,
            format_args!("unexpected exit pid {} status={status:?}", p.pid),
        );
        return Err(Error::Invalid);
    }
    let _ = debug_format(
        log,
        format_args!(
            "child exited pid {} success={} frames={} kernel_bytes={}",
            p.pid,
            status.success(),
            usage.frames,
            usage.kernel_bytes
        ),
    );
    if loss {
        let _ = debug_write(log, "deferred client killed and drained");
        LOSS_PENDING.store(false, Ordering::Release);
    }
    Ok(())
}

pub fn main() -> ExitCode {
    let mut boot = bootstrap();
    let (Some(log), Some(view), Some(parent)) =
        (boot.take("debug_log"), boot.take("ns"), boot.take("job"))
    else {
        return ExitCode::FAILURE;
    };
    match run(log, view, parent) {
        Ok(()) | Err(Error::PeerClosed) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = debug_format(log, format_args!("controller stopped {e:?}"));
            ExitCode::FAILURE
        }
    }
}

// A sibling can lose its control channel before the deferred client
// reports loss. Give that client the same bounded drain on either exit path.
fn wait_for_loss_report() -> Result<(), Error> {
    let until = deadline_after(TIMEOUT);
    while LOSS_PENDING.load(Ordering::Acquire) {
        if sumi_rt::clock_get() >= until {
            return Err(Error::TimedOut);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}

fn run(log: Handle, view: Handle, parent: Handle) -> Result<(), Error> {
    let (control, _) = ns::open_wait(view, CONTROL, 0, deadline_after(TIMEOUT))
        .map_err(|_| Error::AccessDenied)?;
    let base = command(control, CONNECT, Binding::default(), &mut [])?;
    if let Ok((other, _)) = ns::open(view, CONTROL, 0, deadline_after(TIMEOUT)) {
        handle_close(other)?;
        return Err(Error::AccessDenied);
    }
    let _ = debug_write(log, "controller ready");
    let previous = std::sync::Arc::new(std::sync::Mutex::new(None));
    let mut workers: Vec<std::thread::JoinHandle<()>> = Vec::new();
    loop {
        wait_one(control, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)?;
        let mut buf = [0; 52];
        let mut info = MsgInfo::default();
        if let Err(e) = channel_read(control, &mut buf, &mut [], &mut info) {
            if e == Error::PeerClosed {
                wait_for_loss_report()?;
            }
            return Err(e);
        }
        let mode = Header::decode(&buf).map_err(|_| Error::Invalid)?.ordinal;
        if mode == sumi_proto::app::consent::REVIEW
            && info.bytes == 52
            && buf == base.encode(Header::new(mode))
        {
            if let Ok((h, _)) = ns::open(view, "/test/review", 0, deadline_after(TIMEOUT)) {
                handle_close(h)?;
            }
            continue;
        }
        if !matches!(
            mode,
            LAUNCH
                | ALPHA
                | START_FULLSCREEN
                | REMEMBERED
                | PET
                | TILER
                | SHEET
                | SHEET_HANGS
                | SHEET_AGAIN
                | GALLERY
                | DELEGATE
                | SLOW
                | KILL_READ
                | KILL_SUBMITTED
                | PRESSURE
                | WEDGED
                | WEDGED_BARE
                | TRANSFER
                | HOLD
                | EARLY
        ) || info.bytes != 52
            || Header::decode(&buf) != Ok(Header::new(mode))
            || Binding::decode(&buf) != Ok(base)
        {
            return Err(Error::Invalid);
        }
        workers.retain(|w| !w.is_finished());
        if workers.len() >= 3 {
            return Err(Error::NoMemory);
        }
        if mode == SHEET {
            SHEET_RUNS.store(true, Ordering::Release);
        }
        let prev = previous.clone();
        let worker = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                let supervise = || {
                    let port = port_create()?;
                    let _port = owned(port);

                    launch(log, view, parent, port, base, mode, &prev)
                };
                if let Err(e) = supervise() {
                    if e == Error::PeerClosed {
                        let _ = wait_for_loss_report();
                    } else {
                        let _ = debug_format(log, format_args!("controller stopped {e:?}"));
                    }
                    std::process::exit(1);
                }
                if mode == SHEET {
                    SHEET_RUNS.store(false, Ordering::Release);
                }
            })
            .map_err(|_| Error::NoMemory)?;
        workers.push(worker);
    }
}

fn supervise_client(
    log: Handle,
    report: Handle,
    port: Handle,
    control: Handle,
    binding: Binding,
    mode: u32,
    job: Handle,
) -> Result<bool, Error> {
    let mut deferred = false;
    let mut high = (0, 0);
    let mut resume = WAIT_FOREVER;
    let mut exited = false;
    let mut close = false;
    let mut worker = false;
    wait_async(report, SIG_READABLE | SIG_PEER_CLOSED, port, 3)?;
    loop {
        if !exited {
            match port_wait(port, resume) {
                Ok(p) if p.key == 1 => exited = true,
                Ok(p) if p.key == 2 && deferred => {
                    // The client surface and control channels may close in either order.
                    resume = deadline_after(TIMEOUT);
                    continue;
                }
                Ok(p) if p.key == 3 => {}
                Err(Error::TimedOut) if !deferred && resume != WAIT_FOREVER => {
                    channel_write(report, &[1], &[])?;
                    resume = WAIT_FOREVER;
                    continue;
                }
                Err(e) => return Err(e),
                _ => return Err(Error::PeerClosed),
            }
        }
        let mut b = [0; 128];
        let mut info = MsgInfo::default();
        match channel_read(report, &mut b, &mut [], &mut info) {
            Err(Error::PeerClosed) => {
                if !exited && port_wait(port, deadline_after(TIMEOUT))?.key != 1 {
                    return Err(Error::PeerClosed);
                }
                return if close
                    && (worker || is_sheet(mode) || matches!(mode, GALLERY | PET | TILER))
                {
                    Ok(false)
                } else {
                    Err(Error::Invalid)
                };
            }
            Ok(()) => {}
            Err(e) => return Err(e),
        }
        if !binding.matches(&info.stamp) {
            return Err(Error::AccessDenied);
        }
        let text = std::str::from_utf8(&b[..info.bytes as usize]).map_err(|_| Error::Invalid)?;
        match text {
            "hold first" if mode == SLOW => resume = deadline_after(3_000_000_000),
            "hold resize" if mode == SLOW => resume = deadline_after(1_650_000_000),
            "draft close deferred" if mode == DELEGATE && worker && !close => {
                if LOSS_PENDING.swap(true, Ordering::AcqRel) {
                    return Err(Error::Invalid);
                }
                deferred = true;
            }
            "desktop lost draft retained stale vote and target refused" if deferred && !close => {
                let _ = debug_format(log, format_args!("client {} {text}", binding.pid));
                return Ok(true);
            }
            "worker complete" => worker = true,
            "sheet ended while open" if is_sheet(mode) => close = true,
            LOCK_ME if mode == SHEET => {
                lock(control, binding, true)?;
                lock(control, binding, false)?;
            }
            "extension disconnected" if matches!(mode, PET | TILER) => close = true,
            "close allowed last-window quit" => close = true,
            _ => {}
        }
        let u = job_usage(job)?;
        let sample = (u.frames.max(high.0), u.kernel_bytes.max(high.1));
        if sample != high {
            high = sample;
            let _ = debug_format(
                log,
                format_args!(
                    "sample pid {} high_frames={} high_bytes={}",
                    binding.pid, high.0, high.1
                ),
            );
        }
        let _ = debug_format(log, format_args!("client {} {text}", binding.pid));
        if !exited {
            wait_async(report, SIG_READABLE | SIG_PEER_CLOSED, port, 3)?;
        }
    }
}
