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
//! - `fake`: runs `/boot/bin/fakelogin` in front (its streams are this program's), then
//!   answers `fake ended (<status>)`.
//! - `crash`: faults (Review Focus 2: the login prompt comes back).
//! - `crash raw`: sets raw mode on its job (`SET_MODES` on `tty:job`), answers `raw set`, then
//!   faults with the console still raw; `crash borrow`: borrows the screen (`BORROW` on
//!   `tty:job`), answers `borrowing`, then faults with the borrow held (Review Focus 2,
//!   ruling T4-I4: the next login prompt reads a line in canonical mode).
//! - `exit`: exits with 0 (so does the end of the input).
//! - anything else, `<program> <args…>`: runs `/boot/bin/<program>` (found through `PATH`) in
//!   the session's job and answers each line it prints (stdout and stderr) as
//!   `<program>  <line>` (`stdfs  all passed`), then `<program> ended (<status>)`.
//!
//! Anything that goes wrong is answered as `FAILED: …` (a fail-on line of the login boot,
//! through `checker`).

#![feature(sumi_ext)]

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::sumi::startup;
use std::process::{Command, ExitCode, Stdio};

use sumi_abi::{JOB_NEW_APP, JobLimits, MSG_MAX_HANDLES};
use sumi_proto::accounts::{ChangeOwn, Me, UserReply};
use sumi_proto::header::Header;
use sumi_proto::screen::{self, ASPECT_SQUARE, FORMAT_32};
use sumi_proto::term::{self, Modes, SetModes};
use sumi_proto::{OK, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{Error, Handle, call, deadline_after, handle_close, job_create, ns, quota_create};

const SECOND: u64 = 1_000_000_000;
/// How long a request to `accountd` may take (`CHANGE_OWN` checks the old password).
const ANSWER_NS: u64 = 30 * SECOND;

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

/// Runs `/boot/bin/<words[0]>` with the rest as arguments, answering each line it prints.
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
    let spawned = Command::new(program)
        .args(&words[1..])
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(stderr)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return out.answer(&format!("FAILED: {program}: {e}")),
    };
    // The command holds the pipe's write ends no more: the end of the output is the child's.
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
    match Command::new("/boot/bin/fakelogin").status() {
        Ok(status) => out.answer(&format!("fake ended ({status})")),
        Err(e) => out.answer(&format!("FAILED: fakelogin: {e}")),
    }
}

/// `SET_MODES` raw on the job connection `tty`.
fn set_raw(tty: Handle) -> Result<(), String> {
    let reply = ask(tty, encode(|b| SetModes { modes: Modes::RAW }.encode(b))?)?;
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

fn crash() -> ! {
    // SAFETY: none: this faults, on purpose; the kernel ends the process.
    unsafe {
        std::arch::asm!("mov dword ptr [{p}], 0", p = in(reg) 0usize, options(nostack));
    }
    unreachable!("a write to address 0 faults")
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
        match words.as_slice() {
            [] => {}
            ["exit"] => return ExitCode::SUCCESS,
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
            ["changeown"] => match change_own(&user) {
                Ok(answer) => out.answer(&answer),
                Err(why) => out.answer(&format!("FAILED: {why}")),
            },
            ["fake"] => fake(&mut out),
            ["crash"] => crash(),
            ["crash", how @ ("raw" | "borrow")] => crash_holding(&mut out, how),
            words => run(&mut out, words),
        }
    }
}
