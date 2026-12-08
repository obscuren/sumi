//! `passwd`: change a password (consoles spec §16.5; plan 7d Task 5).
//!
//! - `passwd`: your own. It asks for the current password and the new one twice on the
//!   terminal with echo off (`SET_MODES` on its `tty`, put back after), then `CHANGE_OWN` on
//!   `/svc/accounts`, which checks the current one for the kernel's stamp's user.
//! - `passwd <user>`: another's. It asks `privd` for `accounts.change <user>` (the policy and
//!   the admin box: the box asks for **your** password), then for the new password twice, and
//!   sends `SET_PASSWORD` on the one-use connection it got.
//!
//! The passwords are cleared from memory when done, and never printed.
//!
//! Exit codes: 0 changed; 1 a bad command line, or the two new passwords differ; 2 refused or
//! cancelled; 3 something failed.

#![feature(sumi_ext)]

use std::io::{BufRead, Write};
use std::os::sumi::handle::IntoRawHandle;
use std::os::sumi::startup;
use std::process::ExitCode;

use sumi_accounts::{PASSWORD_MAX, Zeroizing};
use sumi_proto::accounts::{ChangeOwn, SetPassword};
use sumi_proto::header::Header;
use sumi_proto::privilege::ACCOUNTS_CHANGE;
use sumi_proto::term::{CurrentModes, GetModes, Modes, SetModes};
use sumi_proto::{CANCELLED, OK, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{Error, Handle, call, deadline_after, handle_close, ns, privilege};

const SECOND: u64 = 1_000_000_000;
/// How long a password check may take: `accountd`'s rate limit (up to 30 s) plus the hash
/// (task 5 review M6).
const CALL_NS: u64 = 60 * SECOND;
/// How long the grant may take: the user answers the admin box meanwhile.
const GRANT_NS: u64 = 300 * SECOND;

/// One request on `conn`: the reply's status.
fn ask(conn: Handle, request: &mut [u8]) -> Status {
    let mut reply = [0u8; 256];
    match call(
        conn,
        request,
        &[],
        &mut reply,
        &mut [],
        deadline_after(CALL_NS),
    ) {
        Ok(info) => {
            let len = (info.bytes as usize).min(reply.len());
            Header::decode(&reply[..len]).map_or_else(|s| s, |h| h.status)
        }
        Err(e) => from_error(e),
    }
}

/// Encodes with `f` into a buffer cleared when dropped.
fn encode(
    f: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Result<Zeroizing<Vec<u8>>, Status> {
    let mut buf = Zeroizing::new(vec![0u8; 1024]);
    let n = f(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

/// The terminal with echo off while it lives (as it was after).
struct NoEcho {
    tty: Option<Handle>,
    was: Modes,
}

impl NoEcho {
    fn new() -> NoEcho {
        let tty = startup::take("tty").map(|h| Handle(h.into_raw_handle()));
        let mut quiet = NoEcho {
            tty,
            was: Modes::COOKED,
        };
        let Some(tty) = quiet.tty else { return quiet };
        let mut buf = [0u8; 64];
        let mut reply = [0u8; 64];
        if let Ok(len) = GetModes.encode(&mut buf)
            && let Ok(info) = call(
                tty,
                &mut buf[..len],
                &[],
                &mut reply,
                &mut [],
                deadline_after(CALL_NS),
            )
            && let Ok(m) = CurrentModes::decode(&reply[..(info.bytes as usize).min(64)])
        {
            quiet.was = m.modes;
        }
        quiet.set(Modes {
            echo: false,
            ..quiet.was
        });
        quiet
    }

    fn set(&self, modes: Modes) {
        let Some(tty) = self.tty else { return };
        let mut buf = [0u8; 64];
        if let Ok(len) = (SetModes { modes }).encode(&mut buf) {
            let _ = ask(tty, &mut buf[..len]);
        }
    }
}

impl Drop for NoEcho {
    fn drop(&mut self) {
        self.set(self.was);
        if let Some(tty) = self.tty {
            let _ = handle_close(tty);
        }
    }
}

/// Prints `prompt` and reads a line (without its end), cleared when dropped.
fn read_secret(prompt: &str) -> Option<Zeroizing<String>> {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    // Room for the longest password and its line end up front: a growing `String` would
    // free earlier copies unzeroed (task 5 review M11). The stdin buffer keeps its own copy.
    let mut line = Zeroizing::new(String::with_capacity(PASSWORD_MAX + 2));
    let n = std::io::stdin().lock().read_line(&mut line).ok()?;
    // The newline was not echoed.
    println!();
    if n == 0 {
        return None;
    }
    while line.ends_with(['\n', '\r']) {
        line.pop();
    }
    Some(line)
}

/// The new password, typed twice the same (with echo off: the caller holds a [`NoEcho`]).
fn new_password() -> Result<Zeroizing<String>, ExitCode> {
    let first = read_secret("New password: ").ok_or(ExitCode::from(1))?;
    let again = read_secret("New password again: ").ok_or(ExitCode::from(1))?;
    if *first != *again {
        eprintln!("passwd: the two differ; nothing changed");
        return Err(ExitCode::from(1));
    }
    Ok(first)
}

fn failed(what: &str, status: Status) -> ExitCode {
    if status == CANCELLED {
        eprintln!("passwd: {what}: cancelled");
        ExitCode::from(2)
    } else if status == from_error(Error::AccessDenied) {
        eprintln!("passwd: {what}: not allowed");
        ExitCode::from(2)
    } else {
        eprintln!("passwd: {what}: {}", StatusName(status));
        ExitCode::from(3)
    }
}

fn own(view: Handle) -> ExitCode {
    let quiet = NoEcho::new();
    let Some(old) = read_secret("Current password: ") else {
        return ExitCode::from(1);
    };
    let new = match new_password() {
        Ok(n) => n,
        Err(code) => return code,
    };
    drop(quiet);
    let (conn, _) = match ns::open(view, "/svc/accounts", 0, deadline_after(CALL_NS)) {
        Ok(c) => c,
        Err(s) => return failed("/svc/accounts", s),
    };
    let status = match encode(|b| {
        ChangeOwn {
            old: old.as_bytes(),
            new: new.as_bytes(),
        }
        .encode(b)
    }) {
        Ok(mut req) => ask(conn, &mut req),
        Err(s) => s,
    };
    let _ = handle_close(conn);
    if status != OK {
        return failed("your password", status);
    }
    println!("password changed");
    ExitCode::SUCCESS
}

fn other(view: Handle, user: &str) -> ExitCode {
    let admin = match privilege::request(view, ACCOUNTS_CHANGE, user, deadline_after(GRANT_NS)) {
        Ok(a) => a,
        Err(s) => return failed(user, s),
    };
    let quiet = NoEcho::new();
    let new = match new_password() {
        Ok(n) => n,
        Err(code) => {
            let _ = handle_close(admin);
            return code;
        }
    };
    drop(quiet);
    let status = match encode(|b| {
        SetPassword {
            name: user,
            new: new.as_bytes(),
        }
        .encode(b)
    }) {
        Ok(mut req) => ask(admin, &mut req),
        Err(s) => s,
    };
    let _ = handle_close(admin);
    if status != OK {
        return failed(user, status);
    }
    println!("password of {user} changed");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(view) = ns::root() else {
        eprintln!("passwd: no namespace");
        return ExitCode::from(3);
    };
    let code = match args.as_slice() {
        [] => own(view),
        [user] => other(view, user),
        _ => {
            eprintln!("usage: passwd [user]");
            ExitCode::from(1)
        }
    };
    let _ = handle_close(view);
    code
}
