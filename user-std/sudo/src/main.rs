//! `sudo <program> [args…]`: run a program as root (consoles spec §16.5; plan 7d Task 5).
//!
//! It sends `RUN_AS_ROOT` to `privd` on `/svc/privilege` with its own job, namespace, `tty`,
//! `fd:0`–`fd:2` and a start-up message of the program's arguments, its environment and its
//! directory (ruling K17). `privd` decides (the policy, then the admin box, which asks for
//! **your** password) and starts the program as uid 0 inside this job, with these handles: the
//! session's limits and Ctrl+C apply to it as to anything else here, and root's only extra
//! power is owning files (N10). `sudo` then waits for it and exits with its code. Ctrl+C is
//! passed on (`Interrupt` on the child's `ctl`, or the child is killed if it does not handle
//! interrupts).
//!
//! Its starter gives it `job` (the job it runs in, which the program joins).
//!
//! Exit codes: the program's; 1 a bad command line or a missing handle; 2 refused or
//! cancelled; 3 something failed; 130 the program was killed.

#![feature(sumi_ext)]

use std::io::Write;
use std::os::sumi::handle::IntoRawHandle;
use std::os::sumi::{interrupt, startup};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sumi_abi::{MSG_MAX_HANDLES, SIG_EXITED, STATUS_EXITED, WAIT_FOREVER};
use sumi_proto::ctl::Message;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::privilege::{RunAsRoot, RunAsRootReply};
use sumi_proto::startup::Startup;
use sumi_proto::{CANCELLED, OK, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, call, channel_read, channel_write,
    deadline_after, handle_close, ns, privilege, process_kill, process_status, wait_one,
};

const SECOND: u64 = 1_000_000_000;
/// How long the answer may take: the user answers the admin box meanwhile.
const GRANT_NS: u64 = 300 * SECOND;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Writes a line to stderr if it is still there (never a panic: the console job's streams
/// end with the job, whose connection the program run as root holds).
fn say(line: std::fmt::Arguments) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Says why and gives the exit code.
fn failed(what: &str, status: Status) -> ExitCode {
    if status == CANCELLED {
        say(format_args!("sudo: {what}: cancelled"));
        ExitCode::from(2)
    } else if status == from_error(Error::AccessDenied) {
        say(format_args!("sudo: {what}: not allowed"));
        ExitCode::from(2)
    } else {
        say(format_args!("sudo: {what}: {}", StatusName(status)));
        ExitCode::from(3)
    }
}

/// The handles `RUN_AS_ROOT` carries, in its order: job, ns, tty, fd:0, fd:1, fd:2.
fn handles() -> Result<[Handle; RunAsRoot::HANDLES], String> {
    let mut got = Vec::new();
    for name in ["job", "ns", "tty", "fd:0", "fd:1", "fd:2"] {
        match startup::take(name) {
            Some(h) => got.push(Handle(h.into_raw_handle())),
            None => {
                close(&got);
                return Err(format!("no {name} handle"));
            }
        }
    }
    <[Handle; RunAsRoot::HANDLES]>::try_from(got).map_err(|_| "handles".to_string())
}

/// Reads the child's `ctl` until it closes: whether it said `HandlesInterrupts` goes to
/// `handles`.
fn watch_ctl(ctl: Handle, handles: Arc<AtomicBool>) {
    let mut buf = [0u8; HEADER_LEN];
    let mut got = [Handle(0); MSG_MAX_HANDLES];
    loop {
        let mut info = MsgInfo::default();
        match channel_read(ctl, &mut buf, &mut got, &mut info) {
            Ok(()) => {
                close(&got[..(info.handles as usize).min(got.len())]);
                let len = (info.bytes as usize).min(buf.len());
                if Message::decode(&buf[..len]) == Ok(Message::HandlesInterrupts) {
                    handles.store(true, Ordering::Relaxed);
                }
            }
            Err(Error::ShouldWait) => {
                if wait_one(ctl, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER).is_err() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(program) = args.first() else {
        say(format_args!("usage: sudo <program> [args…]"));
        return ExitCode::from(1);
    };
    let env: Vec<(String, String)> = std::env::vars().collect();
    let cwd = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|_| "/".into());
    let startup = Startup {
        args: args.iter().map(|a| a.as_bytes()).collect(),
        env: env
            .iter()
            .map(|(k, v)| (k.as_bytes(), v.as_bytes()))
            .collect(),
        cwd: cwd.as_bytes(),
    };
    let mut bytes = vec![0u8; startup.encoded_len()];
    if startup.encode(&mut bytes).is_err() {
        say(format_args!("sudo: the arguments are too long"));
        return ExitCode::from(1);
    }
    let mut request = vec![0u8; bytes.len() + 512];
    let len = match (RunAsRoot {
        path: program,
        startup: &bytes,
    })
    .encode(&mut request)
    {
        Ok(len) => len,
        Err(s) => return failed(program, s),
    };
    let given = match handles() {
        Ok(h) => h,
        Err(why) => {
            say(format_args!("sudo: {why}"));
            return ExitCode::from(1);
        }
    };
    let Some(view) = ns::root() else {
        close(&given);
        say(format_args!("sudo: no namespace"));
        return ExitCode::from(3);
    };
    let opened = ns::open(view, privilege::PATH, 0, deadline_after(GRANT_NS));
    close(&[view]);
    let conn = match opened {
        Ok((c, _)) => c,
        Err(s) => {
            close(&given);
            return failed(privilege::PATH, s);
        }
    };
    let mut reply = [0u8; 256];
    let mut got = [Handle(0); MSG_MAX_HANDLES];
    let called = call(
        conn,
        &mut request[..len],
        &given,
        &mut reply,
        &mut got,
        deadline_after(GRANT_NS),
    );
    close(&[conn]);
    let info = match called {
        Ok(i) => i,
        // A failed write leaves the handles with the caller: closed once it is said.
        Err(e) => {
            let code = failed(program, from_error(e));
            close(&given);
            return code;
        }
    };
    let got = &got[..(info.handles as usize).min(got.len())];
    let reply = &reply[..(info.bytes as usize).min(reply.len())];
    let (process, ctl) = match (RunAsRootReply::decode(reply), got) {
        (Ok(_), &[process, ctl]) => (process, ctl),
        _ => {
            // A refusal gives this program's handles back (its job connection among them,
            // which keeps the console job and its streams): closed once it is said.
            let status = Header::decode(reply).map_or_else(|s| s, |h| h.status);
            let code = failed(
                program,
                if status == OK {
                    sumi_proto::BAD_MESSAGE
                } else {
                    status
                },
            );
            close(got);
            return code;
        }
    };
    // Ctrl+C: passed on, or the child killed.
    let handles_interrupts = Arc::new(AtomicBool::new(false));
    let watched = Arc::clone(&handles_interrupts);
    let _ = std::thread::Builder::new()
        .name("ctl".into())
        .spawn(move || watch_ctl(ctl, watched));
    let _ = interrupt::on_interrupt(move || {
        if handles_interrupts.load(Ordering::Relaxed) {
            let mut msg = [0u8; HEADER_LEN];
            if let Ok(n) = Message::Interrupt.encode(&mut msg) {
                let _ = channel_write(ctl, &msg[..n], &[]);
            }
        } else {
            let _ = process_kill(process);
        }
    });
    if let Err(e) = wait_one(process, SIG_EXITED, WAIT_FOREVER) {
        say(format_args!("sudo: wait: {e:?}"));
        return ExitCode::from(3);
    }
    match process_status(process) {
        Ok(s) if s.state == STATUS_EXITED => ExitCode::from(s.code.clamp(0, 255) as u8),
        Ok(_) => ExitCode::from(130),
        Err(e) => {
            say(format_args!("sudo: {e:?}"));
            ExitCode::from(3)
        }
    }
}
