//! The test users' shell in the login boot (plan 7d Task 4; the real shell comes in plan 7e).
//! `logind` starts it in each session, as the user, with the session's handles and no log
//! handle. It prints `$ `, reads a line (cooked mode: the console echoes it) and answers. Each
//! answer goes to the terminal and is appended to `/tmp/sessiontest.<user>.out` (ruling K22:
//! one file per user, so that two sessions can run at once; mode 0644), whose new lines the
//! login boot's `checker` logs as `checker  <line>`. The commands:
//!
//! - `env`: the environment, one `NAME=value` a line, and `cwd <dir>`.
//! - `log`: `no log handle` if the session gave it no `debug_log` (invariant A4).
//! - `app`: a job made in the session's job is fine; one that starts an app
//!   (`job_create(job, JOB_NEW_APP)`) is refused: `no app right` (invariant A5).
//! - `logcheck`: answers `logcheck`, on which `checker` reads `/svc/log`.
//! - `changeown`: on `/svc/accounts`, `ME` names this user (the kernel's stamp) and
//!   `CHANGE_OWN` with a wrong old password is refused: `change_own denied` (ruling K13).
//! - `fake`: runs `/bin/fakelogin` in front (its streams are this program's), then
//!   answers `fake ended (<status>)`.
//! - `crash`: faults (Review Focus 2: the login prompt comes back).
//! - `crash raw`: sets raw mode on its job (`SET_MODES` on `tty:job`), answers `raw set`, then
//!   faults with the console still raw; `crash borrow`: borrows the screen (`BORROW` on
//!   `tty:job`), answers `borrowing`, then faults with the borrow held (Review Focus 2,
//!   ruling T4-I4: the next login prompt reads a line in canonical mode).
//! - `run <program> [args…]` (plan 7d Task 5): a pipeline job made in the session's job (no
//!   `APP`), opened on the console (`OPEN_JOB` on `tty`: its streams as `fd:0`–`fd:2`, its job
//!   connection as `tty`, the job as `job`) and put in front; answers `<program> exit N` when
//!   the program ends, and puts this program's own job in front again (its number found by
//!   `own_job`).
//! - `killafter <seconds> <program> [args…]` (ruling T5-I1): as `run`, but the program is
//!   killed that many seconds after it starts; answers `<program> killed`.
//! - `after <seconds> <command…>` (ruling K24): waits, then does the command.
//! - `grant2 <driver>` (spec §21 "`privd` grant used once", invariant A6): asks `privd` for
//!   `devices.restart <driver>`, restarts it on the grant, and sends a second `RESTART` on the
//!   same grant: answers `second restart refused`.
//! - `exit`: exits with 0 (so does the end of the input).
//! - anything else, `<program> <args…>`: runs `/bin/<program>` (found through `PATH`) in
//!   the session's job and answers each line it prints (stdout and stderr) as
//!   `<program>  <line>` (`stdfs  all passed`), then `<program> ended (<status>)`.
//!
//! Anything that goes wrong is answered as `FAILED: …` (a fail-on line of the login boot,
//! through `checker`).
//!
//! Started with arguments (`sessiontest <case> [args…]`, plan 7e Task 3, ruling L24(d)), it runs
//! that one case and exits with its status, for the fude boot, where Fude starts it:
//!
//! - `interruptible`: handles Ctrl+C (`interrupt::on_interrupt`) and answers `waiting`; on the
//!   interrupt it writes `interrupted` to `/tmp/int.out` and exits with 0.
//! - `spinner`: answers `spinning` and waits until it is killed (Ctrl+C).
//! - `rawmode`: sets its job's modes to `{ canonical: false, echo: false, keys_as_events: true,
//!   map_newline: false }` (`SET_MODES` on `tty`; Unix's `-icanon -echo isig`, so Ctrl+Z and
//!   Ctrl+C still reach the shell, ruling L12) and answers `raw mode set`; then it ticks every
//!   100 ms, and a tick that comes more than a second late (it was suspended, Ctrl+Z, and is
//!   running again, `fg`) answers `resumed (modes kept)` if `GET_MODES` still gives its modes.
//! - `flood`: writes lines to its stdout until a write fails (its reader is gone) and exits with
//!   141 (128 + Unix's `SIGPIPE`), quietly (ruling L14).
//! - `lists <n>` (phase 7.6 Task 8, ruling 76-T4c-snap): asks `privd` for `processes.list` `n`
//!   times and keeps each list unread, then answers `lists: ` and each outcome (`granted`, or
//!   the status: `BUSY` for a third, two unread lists being an app's most) and exits.
//! - `take <n>`: copies the first `n` bytes of its stdin to its stdout and exits with 0. It reads
//!   its `fd:0` stream itself, never more than it copies (`std`'s stdin would read ahead into its
//!   buffer), so a second reader of the same stream reads on where it stopped (ruling L10).
//!
//! - `subsession` (phase 7.5b Task 7; spec §5.5, invariant D13): opens a sub-session on the job
//!   it runs in (`OPEN_SUBSESSION`, through `std`'s terminal) and a job in it; a second
//!   sub-session on the same job must be refused (`BUSY`), and from the sub-session
//!   `CONNECT_JOB` and `SET_FOREGROUND` of every job number but its own (the job it runs in,
//!   the session's other jobs) must answer `NOT_FOUND`, of its own `OK`. Answers `subsession:
//!   second BUSY, 99 other jobs NOT_FOUND, own OK`. It puts nothing in front, so the keys
//!   stay its line's.
//! - `held-fude`: holds a sub-session on its job, answers `holding`, and runs `/bin/fude`
//!   on its own streams, its stderr through a pipe: that shell is refused a sub-session
//!   (`BUSY`), must say so and read its lines without job control. When it ends: `fude said:
//!   <line>` for each line of its stderr, then `fude exit <code>`.
//! - `full-fude`: opens a sub-session and jobs in it until the console refuses one (`BUSY`:
//!   all the jobs a sub-session may take are taken), puts the first in front, answers `full
//!   after <n> jobs`, and runs `/bin/fude` in that job (its streams and connection, its
//!   stderr through a pipe): that shell gets its sub-session but no job in it, must say so and
//!   read its lines without job control. Then as `held-fude`.
//! - `eof-fude`: opens a sub-session and a job in it, puts the job in front, answers `end the
//!   input` and waits for the job's key input to end (Ctrl+D typed now, at the job's empty
//!   cooked line, makes the console close it), answers `input ended`, and starts
//!   `/bin/fude` as `logind` starts a login shell, on that job: the sub-session as its
//!   session (`tty`), the job as the one it is in front as (`tty:job`, `SUMI_TTY_JOB`), the
//!   job's streams. That shell's editor finds its key input ended before its first read: it
//!   must take that as the end of its input and exit (`eof-fude: exit 0`), as on Ctrl+D. A shell
//!   still running 20 s later is killed, and the case fails.
//!
//! Only `waiting`, `spinning`, `raw mode set`, `resumed …` and the four cases' lines above are
//! answers (to stdout and the out file); `flood` and `take` write nothing else.

#![feature(sumi_ext)]

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::sumi::process::CommandExt;
use std::os::sumi::startup;
use std::process::{Command, ExitCode, Stdio};

use sumi_abi::{JOB_NEW_APP, JOB_RIGHTS, JobLimits, MSG_MAX_HANDLES};
use sumi_proto::accounts::{ChangeOwn, Me, UserReply};
use sumi_proto::header::Header;
use sumi_proto::privilege::{DEVICES_RESTART, PROCESSES_LIST};
use sumi_proto::screen::{self, ASPECT_SQUARE, FORMAT_32};
use sumi_proto::term::{
    self, ConnectJob, CurrentModes, GetModes, JobOpened, Modes, OpenJob, SetForeground, SetModes,
};
use sumi_proto::{OK, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, call, deadline_after, handle_close,
    handle_duplicate, job_create, ns, privilege, quota_create, stream_read, wait_one,
};

const SECOND: u64 = 1_000_000_000;
/// How long a request to `accountd` may take (`CHANGE_OWN` checks the old password).
const ANSWER_NS: u64 = 30 * SECOND;
/// How long a grant may take: the user answers the admin box meanwhile.
const GRANT_NS: u64 = 300 * SECOND;

/// Where answers go.
struct Out {
    file: Option<File>,
}

impl Out {
    /// Prints `line` and appends it to the out file.
    fn answer(&mut self, line: &str) {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
        if let Some(f) = &mut self.file {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// The `RawHandle` of an owned handle, as a `sumi_rt` handle the caller now owns.
fn raw(h: std::os::sumi::handle::OwnedHandle) -> Handle {
    use std::os::sumi::handle::IntoRawHandle;
    Handle(h.into_raw_handle())
}

fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// `app` (invariant A5).
fn app() -> String {
    let Some(job) = startup::take("job").map(raw) else {
        return "FAILED: no job handle".into();
    };
    let answer = match job_create(job, &JobLimits::UNLIMITED, 0) {
        Ok(inner) => {
            let _ = handle_close(inner);
            match job_create(job, &JobLimits::UNLIMITED, JOB_NEW_APP) {
                Err(Error::AccessDenied) => "no app right".to_string(),
                Ok(made) => {
                    let _ = handle_close(made);
                    "FAILED: a session made an app".to_string()
                }
                Err(e) => format!("FAILED: job_create(JOB_NEW_APP): {e:?}"),
            }
        }
        Err(e) => format!("FAILED: job_create: {e:?}"),
    };
    let _ = handle_close(job);
    answer
}

/// One request on `conn`: the reply.
fn ask(conn: Handle, mut request: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut reply = vec![0u8; 4096];
    let info = call(
        conn,
        &mut request,
        &[],
        &mut reply,
        &mut [],
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("call: {e:?}"))?;
    reply.truncate(info.bytes as usize);
    Ok(reply)
}

fn encode(encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; 1024];
    let n = encode(&mut buf).map_err(|s| format!("encode: {}", StatusName(s)))?;
    buf.truncate(n);
    Ok(buf)
}

/// `changeown` (ruling K13).
fn change_own(user: &str) -> Result<String, String> {
    let view = ns::root().ok_or("no namespace")?;
    let opened = ns::open(view, "/svc/accounts", 0, deadline_after(ANSWER_NS));
    let _ = handle_close(view);
    let (conn, _) = opened.map_err(|s| format!("/svc/accounts: {}", StatusName(s)))?;
    let checked = (|| {
        let reply = ask(conn, encode(|b| Me.encode(b))?)?;
        match UserReply::decode(&reply) {
            Ok(me) if me.user.name == user => {}
            Ok(me) => return Err(format!("ME names {}", me.user.name)),
            Err(_) => return Err(format!("ME: {}", StatusName(status_of(&reply)))),
        }
        let request = encode(|b| {
            ChangeOwn {
                old: b"not-the-password",
                new: b"another-password",
            }
            .encode(b)
        })?;
        match status_of(&ask(conn, request)?) {
            s if s == from_error(Error::AccessDenied) => Ok("change_own denied".to_string()),
            s => Err(format!(
                "change_own with a wrong password: {}",
                StatusName(s)
            )),
        }
    })();
    let _ = handle_close(conn);
    checked
}

/// Runs `/bin/<words[0]>` with the rest as arguments, answering each line it prints.
fn run(out: &mut Out, words: &[&str]) {
    let program = words[0];
    let (reader, writer) = match std::io::pipe() {
        Ok(p) => p,
        Err(e) => return out.answer(&format!("FAILED: pipe: {e}")),
    };
    let stderr = match writer.try_clone() {
        Ok(w) => w,
        Err(e) => return out.answer(&format!("FAILED: pipe: {e}")),
    };
    let mut command = Command::new(program);
    // `stdfs` starts programs itself (its `sys_start` case): the session's job, as a shell
    // gives it to what it runs (`std` gives a child no `job`).
    if program == "stdfs"
        && let Some(job) = startup::take("job")
    {
        command.handle("job", job);
    }
    let spawned = command
        .args(&words[1..])
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(stderr)
        .spawn();
    // The command holds the pipe's write ends: without it the end of the output is the
    // child's.
    drop(command);
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return out.answer(&format!("FAILED: {program}: {e}")),
    };
    for line in BufReader::new(reader).lines() {
        match line {
            Ok(line) => out.answer(&format!("{program}  {line}")),
            Err(_) => break,
        }
    }
    match child.wait() {
        Ok(status) => out.answer(&format!("{program} ended ({status})")),
        Err(e) => out.answer(&format!("FAILED: {program}: {e}")),
    }
}

/// `fake` (Review Focus 3): `fakelogin` in front, on this program's own streams.
fn fake(out: &mut Out) {
    match Command::new("/bin/fakelogin").status() {
        Ok(status) => out.answer(&format!("fake ended ({status})")),
        Err(e) => out.answer(&format!("FAILED: fakelogin: {e}")),
    }
}

/// `SET_MODES` raw on the job connection `tty`.
fn set_raw(tty: Handle) -> Result<(), String> {
    set_modes(tty, Modes::RAW)
}

/// `SET_MODES` with `modes` on the job connection `tty`.
fn set_modes(tty: Handle, modes: Modes) -> Result<(), String> {
    let reply = ask(tty, encode(|b| SetModes { modes }.encode(b))?)?;
    match status_of(&reply) {
        OK => Ok(()),
        s => Err(format!("SetModes: {}", StatusName(s))),
    }
}

/// `BORROW` of a 320×200 picture on the job connection `tty` (its quota of the session's
/// job): the handles it gave, kept until the crash.
fn borrow(tty: Handle) -> Result<Vec<Handle>, String> {
    let quota = quota_create(128).map_err(|e| format!("quota: {e:?}"))?;
    let mut request = encode(|b| {
        term::Borrow(screen::Borrow {
            width: 320,
            height: 200,
            format: FORMAT_32,
            aspect: ASPECT_SQUARE,
        })
        .encode(b)
    })?;
    let mut reply = vec![0u8; 256];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = call(
        tty,
        &mut request,
        &[quota],
        &mut reply,
        &mut handles,
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("Borrow: {e:?}"))?;
    reply.truncate(info.bytes as usize);
    let got = (info.handles as usize).min(MSG_MAX_HANDLES);
    match term::Borrowed::decode(&reply) {
        Ok(_) => Ok(handles[..got].to_vec()),
        Err(_) => Err(format!("Borrow: {}", StatusName(status_of(&reply)))),
    }
}

/// `crash raw` and `crash borrow`: the console held, then the fault.
fn crash_holding(out: &mut Out, how: &str) {
    let Some(tty) = startup::take("tty:job").map(raw) else {
        return out.answer("FAILED: no tty:job");
    };
    let held = match how {
        "raw" => set_raw(tty).map(|()| "raw set"),
        _ => borrow(tty).map(|_kept| "borrowing"),
    };
    match held {
        Ok(answer) => {
            out.answer(answer);
            crash()
        }
        Err(why) => out.answer(&format!("FAILED: crash {how}: {why}")),
    }
}

/// `h`, owned (for `CommandExt::handle`).
fn owned(h: Handle) -> std::os::sumi::handle::OwnedHandle {
    use std::os::sumi::handle::FromRawHandle;
    // SAFETY: `h` is a handle of this process that nothing here uses or closes after this: the
    // command takes it.
    unsafe { std::os::sumi::handle::OwnedHandle::from_raw_handle(h.0) }
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// `SET_FOREGROUND` of `job` on the session connection `tty`.
fn set_front(tty: Handle, job: u32) -> Result<(), String> {
    let reply = ask(tty, encode(|b| SetForeground { job }.encode(b))?)?;
    match status_of(&reply) {
        OK => Ok(()),
        s => Err(format!("SetForeground: {}", StatusName(s))),
    }
}

/// This program's own job's number on the console (`logind` opened the job for the login
/// dialogue): nothing answers it, and a console numbers its jobs on from one session to the
/// next, so it is found. Called right after `run` opened job `opened`, while this program's
/// job is the session's only other one and in front: the newest number below `opened` that
/// `SET_FOREGROUND` accepts (a no-op for the job already in front; any other is `NOT_FOUND`).
fn own_job(tty: Handle, opened: u32) -> Result<u32, String> {
    for job in (1..opened).rev() {
        let reply = ask(tty, encode(|b| SetForeground { job }.encode(b))?)?;
        if status_of(&reply) == OK {
            return Ok(job);
        }
    }
    Err("SetForeground: no own job below the new one".into())
}

/// `OPEN_JOB` on the session connection `tty`: the job's number and its stdin, stdout,
/// stderr and job connection.
fn open_job(tty: Handle) -> Result<(u32, [Handle; JobOpened::HANDLES]), String> {
    let mut request = encode(|b| OpenJob.encode(b))?;
    let mut reply = vec![0u8; 256];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = call(
        tty,
        &mut request,
        &[],
        &mut reply,
        &mut handles,
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("OpenJob: {e:?}"))?;
    reply.truncate(info.bytes as usize);
    let got = &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)];
    match (
        JobOpened::decode(&reply),
        <[Handle; JobOpened::HANDLES]>::try_from(got),
    ) {
        (Ok(o), Ok(h)) => Ok((o.job, h)),
        _ => {
            close(got);
            Err(format!("OpenJob: {}", StatusName(status_of(&reply))))
        }
    }
}

/// `run <program> [args…]`: the program as a job in front (see the module docs); with
/// `kill_after`, killed that many seconds after it starts (`killafter`).
fn run_front(out: &mut Out, tty: Option<Handle>, words: &[&str], kill_after: Option<u64>) {
    let Some(tty) = tty else {
        return out.answer("FAILED: run: no tty");
    };
    let Some(session) = startup::take("job").map(raw) else {
        return out.answer("FAILED: run: no job handle");
    };
    let made = job_create(session, &JobLimits::UNLIMITED, 0);
    let _ = handle_close(session);
    let pipeline = match made {
        Ok(j) => j,
        Err(e) => return out.answer(&format!("FAILED: run: job_create: {e:?}")),
    };
    let given = match handle_duplicate(pipeline, JOB_RIGHTS) {
        Ok(g) => g,
        Err(e) => {
            close(&[pipeline]);
            return out.answer(&format!("FAILED: run: job handle: {e:?}"));
        }
    };
    let (number, [stdin, stdout, stderr, conn]) = match open_job(tty) {
        Ok(o) => o,
        Err(why) => {
            close(&[pipeline, given]);
            return out.answer(&format!("FAILED: run: {why}"));
        }
    };
    let own = match own_job(tty, number).and_then(|own| set_front(tty, number).map(|()| own)) {
        Ok(own) => own,
        Err(why) => {
            close(&[pipeline, given, stdin, stdout, stderr, conn]);
            return out.answer(&format!("FAILED: run: {why}"));
        }
    };
    // A failed spawn consumes the handles given.
    let spawned = Command::new(words[0])
        .args(&words[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .handle("fd:0", owned(stdin))
        .handle("fd:1", owned(stdout))
        .handle("fd:2", owned(stderr))
        .handle("tty", owned(conn))
        .handle("job", owned(given))
        .job(owned(pipeline))
        .spawn();
    let waited = spawned.and_then(|mut child| {
        if let Some(secs) = kill_after {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            child.kill()?;
            child.wait()?;
            return Ok(None);
        }
        child.wait().map(Some)
    });
    let answer = match waited {
        Ok(None) => format!("{} killed", words[0]),
        Ok(Some(status)) => match status.code() {
            Some(code) => format!("{} exit {code}", words[0]),
            None => format!("{} exit ({status})", words[0]),
        },
        Err(e) => format!("FAILED: run {}: {e}", words[0]),
    };
    out.answer(&answer);
    if let Err(why) = set_front(tty, own) {
        out.answer(&format!("FAILED: run: {why}"));
    }
}

/// `grant2 <driver>` (invariant A6).
fn grant2(driver: &str) -> String {
    let Some(view) = ns::root() else {
        return "FAILED: grant2: no namespace".into();
    };
    let granted = privilege::request(view, DEVICES_RESTART, driver, deadline_after(GRANT_NS));
    let _ = handle_close(view);
    let grant = match granted {
        Ok(g) => g,
        Err(s) => return format!("FAILED: grant2: {}", StatusName(s)),
    };
    let first = privilege::restart(grant, driver, deadline_after(ANSWER_NS));
    let second = privilege::restart(grant, driver, deadline_after(ANSWER_NS));
    let _ = handle_close(grant);
    match (first, second) {
        (OK, s) if s == from_error(Error::AccessDenied) => "second restart refused".into(),
        (first, second) => format!(
            "FAILED: grant2: {} then {}",
            StatusName(first),
            StatusName(second)
        ),
    }
}

/// `lists <n>` (phase 7.6 Task 8, ruling 76-T4c-snap): asks `privd` for `processes.list` `n`
/// times, keeping every list it is given unread (its grant held, nothing read from it), and
/// answers `lists: ` and each request's outcome (`granted`, or the status: `BUSY` past the two
/// unread lists an app may hold); then exits, which closes the lists.
fn lists(out: &mut Out, n: &str) -> ExitCode {
    let Ok(n) = n.parse::<u32>() else {
        out.answer("FAILED: lists: not a number");
        return ExitCode::from(2);
    };
    let Some(view) = ns::root() else {
        out.answer("FAILED: lists: no namespace");
        return ExitCode::from(3);
    };
    let mut held = Vec::new();
    let mut words = Vec::new();
    for _ in 0..n {
        match privilege::request(view, PROCESSES_LIST, "", deadline_after(GRANT_NS)) {
            Ok(list) => {
                held.push(list);
                words.push("granted".to_string());
            }
            Err(s) => words.push(StatusName(s).to_string()),
        }
    }
    out.answer(&format!("lists: {}", words.join(" ")));
    for list in held {
        let _ = handle_close(list);
    }
    let _ = handle_close(view);
    ExitCode::SUCCESS
}

/// One command line.
fn dispatch(out: &mut Out, tty: Option<Handle>, user: &str, words: &[&str]) {
    match words {
        [] => {}
        ["env"] => {
            for (name, value) in std::env::vars() {
                out.answer(&format!("{name}={value}"));
            }
            match std::env::current_dir() {
                Ok(dir) => out.answer(&format!("cwd {}", dir.display())),
                Err(e) => out.answer(&format!("FAILED: cwd: {e}")),
            }
        }
        ["log"] => match startup::take("debug_log") {
            None => out.answer("no log handle"),
            Some(_) => out.answer("FAILED: a session program has a log handle"),
        },
        ["app"] => out.answer(&app()),
        ["logcheck"] => out.answer("logcheck"),
        ["changeown"] => match change_own(user) {
            Ok(answer) => out.answer(&answer),
            Err(why) => out.answer(&format!("FAILED: {why}")),
        },
        ["fake"] => fake(out),
        ["crash"] => crash(),
        ["crash", how @ ("raw" | "borrow")] => crash_holding(out, how),
        ["run", program, ..] if !program.is_empty() => run_front(out, tty, &words[1..], None),
        ["killafter", secs, program, ..] if !program.is_empty() => match secs.parse() {
            Ok(secs) => run_front(out, tty, &words[2..], Some(secs)),
            Err(_) => out.answer("FAILED: killafter: seconds"),
        },
        ["after", secs, rest @ ..] if !rest.is_empty() => match secs.parse::<u64>() {
            Ok(secs) => {
                std::thread::sleep(std::time::Duration::from_secs(secs));
                dispatch(out, tty, user, rest);
            }
            Err(_) => out.answer(&format!("FAILED: after {secs}: not a number")),
        },
        ["grant2", driver] => out.answer(&grant2(driver)),
        words => run(out, words),
    }
}

fn crash() -> ! {
    // SAFETY: none: this faults, on purpose; the kernel ends the process.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("str wzr, [{p}]", p = in(reg) 0usize, options(nostack));
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mov dword ptr [{p}], 0", p = in(reg) 0usize, options(nostack));
    }
    unreachable!("a write to address 0 faults")
}

/// `rawmode`'s modes (ruling L12): no line editing, no echo, no newline mapping, but Ctrl+C,
/// Ctrl+Z and Ctrl+\ still events for the shell.
const RAW_EVENTS: Modes = Modes {
    canonical: false,
    echo: false,
    keys_as_events: true,
    map_newline: false,
};

/// Waits until the process is killed.
fn wait_forever() -> ! {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// `interruptible`: see the module docs.
fn interruptible(out: &mut Out) -> ExitCode {
    let handled = std::os::sumi::interrupt::on_interrupt(|| {
        let _ = std::fs::write("/tmp/int.out", "interrupted\n");
        std::process::exit(0);
    });
    if let Err(e) = handled {
        out.answer(&format!("FAILED: on_interrupt: {e}"));
        return ExitCode::FAILURE;
    }
    out.answer("waiting");
    wait_forever()
}

/// `rawmode`: see the module docs.
fn rawmode(out: &mut Out) -> ExitCode {
    let Some(tty) = startup::take("tty").map(raw) else {
        out.answer("FAILED: rawmode: no tty");
        return ExitCode::FAILURE;
    };
    if let Err(why) = set_modes(tty, RAW_EVENTS) {
        out.answer(&format!("FAILED: rawmode: {why}"));
        return ExitCode::FAILURE;
    }
    out.answer("raw mode set");
    let tick = std::time::Duration::from_millis(100);
    loop {
        let before = std::time::Instant::now();
        std::thread::sleep(tick);
        if before.elapsed() < std::time::Duration::from_secs(1) {
            continue;
        }
        let modes = encode(|b| GetModes.encode(b))
            .and_then(|request| ask(tty, request))
            .and_then(|reply| {
                CurrentModes::decode(&reply)
                    .map(|m| m.modes)
                    .map_err(|_| format!("GetModes: {}", StatusName(status_of(&reply))))
            });
        match modes {
            Ok(m) if m == RAW_EVENTS => out.answer("resumed (modes kept)"),
            Ok(m) => out.answer(&format!("FAILED: rawmode: modes {m:?} after resuming")),
            Err(why) => out.answer(&format!("FAILED: rawmode: {why}")),
        }
    }
}

/// `flood`: see the module docs.
fn flood() -> ExitCode {
    let line = b"flood flood flood flood flood flood flood flood flood flood flood flood\n";
    let mut stdout = std::io::stdout().lock();
    loop {
        if stdout.write_all(line).is_err() {
            return ExitCode::from(141);
        }
    }
}

/// `take <n>`: see the module docs.
fn take(n: &str) -> ExitCode {
    let Ok(n) = n.parse::<usize>() else {
        eprintln!("sessiontest: take {n}: not a number");
        return ExitCode::from(2);
    };
    let Some(input) = startup::take("fd:0").map(raw) else {
        return ExitCode::SUCCESS;
    };
    let mut stdout = std::io::stdout().lock();
    let mut buf = [0u8; 4096];
    let mut left = n;
    let result = loop {
        if left == 0 {
            break Ok(());
        }
        let want = left.min(buf.len());
        match stream_read(input, &mut buf[..want]) {
            Ok(got) => {
                left -= got;
                if let Err(e) = stdout.write_all(&buf[..got]) {
                    break Err(e.to_string());
                }
            }
            Err(Error::ShouldWait) => {
                if let Err(e) = wait_one(input, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER) {
                    break Err(format!("{e:?}"));
                }
            }
            // The writer is gone and nothing is left: the input's end.
            Err(Error::PeerClosed) => break Ok(()),
            Err(e) => break Err(format!("{e:?}")),
        }
    };
    let _ = handle_close(input);
    match result.and_then(|()| stdout.flush().map_err(|e| e.to_string())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sessiontest: take: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `sessiontest <case> [args…]` (ruling L24(d)): runs that case, its status the exit status.
/// One request on `conn` whose reply may bring handles: its status and the handles.
fn ask_handles(conn: Handle, mut request: Vec<u8>) -> Result<(Status, Vec<Handle>), String> {
    let mut reply = vec![0u8; 256];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = call(
        conn,
        &mut request,
        &[],
        &mut reply,
        &mut handles,
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("call: {e:?}"))?;
    reply.truncate(info.bytes as usize);
    let got = handles[..(info.handles as usize).min(MSG_MAX_HANDLES)].to_vec();
    Ok((status_of(&reply), got))
}

/// The sub-session connection of the job this program runs in, opened through `std`.
fn open_sub() -> Result<std::os::sumi::handle::OwnedHandle, String> {
    std::os::sumi::terminal::current()
        .ok_or("no terminal")?
        .open_subsession()
        .map_err(|e| format!("OpenSubsession: {e}"))
}

/// The other job numbers `subsession` asks for: every number a console of this boot has
/// given (it counts up from 1, a few a command line) and many it has not.
const OTHER_JOBS: u32 = 100;

/// `subsession` (see the module docs): its answer.
fn subsession() -> Result<String, String> {
    use std::os::sumi::handle::AsRawHandle;
    let held = open_sub()?;
    let sub = Handle(held.as_raw_handle());
    let second = match std::os::sumi::terminal::current().map(|t| t.open_subsession()) {
        Some(Err(e)) if e.kind() == std::io::ErrorKind::ResourceBusy => "BUSY",
        Some(Err(e)) => return Err(format!("the second sub-session: {e}")),
        Some(Ok(_)) => return Err("a second sub-session on one job".into()),
        None => return Err("no terminal".into()),
    };
    let (own, handles) = open_job(sub)?;
    let mut others = 0;
    for job in (1..=OTHER_JOBS).filter(|&job| job != own) {
        let (connect, got) = ask_handles(sub, encode(|b| ConnectJob { job }.encode(b))?)?;
        close(&got);
        let front = status_of(&ask(sub, encode(|b| SetForeground { job }.encode(b))?)?);
        if connect != sumi_proto::NOT_FOUND || front != sumi_proto::NOT_FOUND {
            close(&handles);
            return Err(format!(
                "job {job} from a sub-session: ConnectJob {}, SetForeground {}",
                StatusName(connect),
                StatusName(front)
            ));
        }
        others += 1;
    }
    let (connect, got) = ask_handles(sub, encode(|b| ConnectJob { job: own }.encode(b))?)?;
    let reached = connect == OK && got.len() == ConnectJob::REPLY_HANDLES;
    close(&got);
    close(&handles);
    if !reached {
        return Err(format!("its own job: ConnectJob {}", StatusName(connect)));
    }
    Ok(format!(
        "subsession: second {second}, {others} other jobs NOT_FOUND, own OK"
    ))
}

/// Runs `fude` (a `Command` with its streams set) to its end and answers what it said on its
/// stderr, a pipe, and how it ended.
fn fude_said(out: &mut Out, command: &mut Command) -> Result<(), String> {
    use std::io::Read;
    // The job this program runs in, for the shell's pipelines: `std` gives a child no `job`.
    if let Some(job) = startup::take("job") {
        command.handle("job", job);
    }
    let mut child = command
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("fude: {e}"))?;
    let status = child.wait().map_err(|e| format!("fude: {e}"))?;
    let mut said = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut said);
    }
    for line in said.lines() {
        out.answer(&format!("fude said: {line}"));
    }
    match status.code() {
        Some(code) => out.answer(&format!("fude exit {code}")),
        None => out.answer(&format!("fude exit ({status})")),
    }
    Ok(())
}

const FUDE: &str = "/bin/fude";

/// `held-fude` (see the module docs).
fn held_fude(out: &mut Out) -> Result<(), String> {
    let _held = open_sub()?;
    out.answer("holding");
    fude_said(out, &mut Command::new(FUDE))
}

/// `full-fude` (see the module docs).
fn full_fude(out: &mut Out) -> Result<(), String> {
    use std::os::sumi::handle::AsRawHandle;
    let held = open_sub()?;
    let sub = Handle(held.as_raw_handle());
    let mut jobs = Vec::new();
    // A console has 16 jobs at most (`consoled`'s `MAX_JOBS`): a few past that is plenty.
    let refused = loop {
        if jobs.len() > 24 {
            break Err("no refusal after 24 jobs".to_string());
        }
        match open_job(sub) {
            // Every job keeps all it was given, its three streams too (a stream is two
            // 64 KiB rings charged to the console that made it): the console's own
            // kernel-bytes cap holds all the jobs it lets a program open, so the refusal is
            // `BUSY` (no slot for a sub-session's job), never `NoMemory` (the final review's
            // I-1: before, the bytes ran out at the 21st job, short of the slots).
            Ok(job) => jobs.push(job),
            Err(why) => break Ok(why),
        }
    };
    let result = refused.and_then(|why| {
        if !why.ends_with(&format!("{}", StatusName(sumi_proto::BUSY))) {
            return Err(format!("the job refused after {}: {why}", jobs.len()));
        }
        if jobs.is_empty() {
            return Err("no job before the refusal".into());
        }
        let (number, [stdin, stdout, stderr, conn]) = jobs.remove(0);
        close(&[stderr]);
        if let Err(why) = set_front(sub, number) {
            close(&[stdin, stdout, conn]);
            return Err(why);
        }
        out.answer(&format!("full after {} jobs", jobs.len() + 1));
        // Its stdin and stdout are the job's, marked the console's; a failed spawn consumes
        // the handles given.
        fude_said(
            out,
            Command::new(FUDE)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .handle("fd:0", owned(stdin))
                .handle("fd:1", owned(stdout))
                .handle("tty", owned(conn))
                .terminal(0b011),
        )
    });
    for (_, handles) in &jobs {
        close(handles);
    }
    result
}

/// How long `eof-fude` gives its shell to end, in 50 ms steps: 20 s.
const EOF_FUDE_TRIES: u32 = 400;

/// `eof-fude` (see the module docs).
fn eof_fude(out: &mut Out) -> Result<(), String> {
    use std::os::sumi::handle::AsRawHandle;
    let session = open_sub()?;
    let (number, [stdin, stdout, stderr, conn]) = open_job(Handle(session.as_raw_handle()))?;
    let streams = [stdin, stdout, stderr, conn];
    if let Err(why) = set_front(Handle(session.as_raw_handle()), number) {
        close(&streams);
        return Err(why);
    }
    out.answer("end the input");
    // Nothing is typed into this job but the Ctrl+D: whatever comes before the end is dropped.
    let mut buf = [0u8; 64];
    let ended = loop {
        match stream_read(stdin, &mut buf) {
            Ok(0) | Err(Error::PeerClosed) => break Ok(()),
            Ok(_) => {}
            Err(Error::ShouldWait) => {
                let wanted = SIG_READABLE | SIG_PEER_CLOSED;
                if let Err(e) = wait_one(stdin, wanted, deadline_after(GRANT_NS)) {
                    break Err(format!("the job's input did not end: {e:?}"));
                }
            }
            Err(e) => break Err(format!("the job's input: {e:?}")),
        }
    };
    if let Err(why) = ended {
        close(&streams);
        return Err(why);
    }
    out.answer("input ended");
    // As `logind` starts a login shell (its `spawn_shell`); a failed spawn consumes the
    // handles given.
    let mut command = Command::new(FUDE);
    if let Some(job) = startup::take("job") {
        command.handle("job", job);
    }
    let mut shell = command
        .env("SUMI_TTY_JOB", number.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .handle("tty", session)
        .handle("fd:0", owned(stdin))
        .handle("fd:1", owned(stdout))
        .handle("fd:2", owned(stderr))
        .handle("tty:job", owned(conn))
        .terminal(0b111)
        .spawn()
        .map_err(|e| format!("fude: {e}"))?;
    for _ in 0..EOF_FUDE_TRIES {
        match shell.try_wait().map_err(|e| format!("fude: {e}"))? {
            Some(status) => {
                match status.code() {
                    Some(code) => out.answer(&format!("eof-fude: exit {code}")),
                    None => out.answer(&format!("eof-fude: exit ({status})")),
                }
                return Ok(());
            }
            None => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    let _ = shell.kill();
    let _ = shell.wait();
    Err("the shell still ran 20 s after its key input had ended".into())
}

/// A case's result as its exit code; a failure is answered as `FAILED: …`.
fn answered(out: &mut Out, result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            out.answer(&format!("FAILED: {why}"));
            ExitCode::from(1)
        }
    }
}

fn case(out: &mut Out, args: &[&str]) -> ExitCode {
    match args {
        ["interruptible"] => interruptible(out),
        ["spinner"] => {
            out.answer("spinning");
            wait_forever()
        }
        ["rawmode"] => rawmode(out),
        ["flood"] => flood(),
        ["take", n] => take(n),
        ["subsession"] => {
            let result = subsession().map(|line| out.answer(&line));
            answered(out, result)
        }
        ["held-fude"] => {
            let result = held_fude(out);
            answered(out, result)
        }
        ["full-fude"] => {
            let result = full_fude(out);
            answered(out, result)
        }
        ["eof-fude"] => {
            let result = eof_fude(out);
            answered(out, result)
        }
        ["lists", n] => lists(out, n),
        _ => {
            eprintln!("sessiontest: unknown case {args:?}");
            ExitCode::from(2)
        }
    }
}

fn main() -> ExitCode {
    let user = std::env::var("USER").unwrap_or_else(|_| "nobody".into());
    let path = format!("/tmp/sessiontest.{user}.out");
    let mut out = Out {
        file: OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok(),
    };
    if out.file.is_none() {
        // Without the file nothing reaches the log; the terminal still shows it.
        out.answer(&format!("FAILED: cannot open {path}"));
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        return case(&mut out, &args);
    }
    // Kept for `run` (taken once).
    let tty = startup::take("tty").map(raw);
    let stdin = std::io::stdin();
    let mut line = String::new();
    loop {
        print!("$ ");
        let _ = std::io::stdout().flush();
        line.clear();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => return ExitCode::SUCCESS,
            Ok(_) => {}
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        if words == ["exit"] {
            return ExitCode::SUCCESS;
        }
        dispatch(&mut out, tty, &user, &words);
    }
}
