//! `passwd`: change a password (consoles spec §16.5; plan 7d Task 5).
//!
//! - `passwd`: your own. It asks for the current password and the new one twice on the
//!   terminal with echo off (through `std`'s terminal, its own connection to its console job,
//!   put back after; with no terminal whose echo it can turn off it refuses), then
//!   `CHANGE_OWN` on `/svc/accounts`, which checks the current one for the kernel's stamp's
//!   user.
//! - `passwd <user>`: another's. It asks `privd` for `accounts.change <user>` (the policy and
//!   the admin box: the box asks for **your** password), then for the new password twice, and
//!   sends `SET_PASSWORD` on the one-use connection it got.
//!
//! The passwords are cleared from memory when done, and never printed.
//!
//! Its command line is `sumi-args`' (plan 7e Task 6: moved into the tools, with `--help` and a
//! completion file).
//!
//! Exit codes: 0 changed; 1 the two new passwords differ, or the input ended; 2 a bad command
//! line, or refused or cancelled; 3 something failed (on the Mac, which has no accounts to
//! change, always).

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

use std::process::ExitCode;

use tools::specs;

fn main() -> ExitCode {
    let args = specs::PASSWD.args();
    if args.operands.len() > 1 {
        specs::PASSWD.usage_error("too many operands");
    }
    sumi::run(args.operands.first().map(String::as_str))
}

/// The Mac has no accounts to change.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: Option<&str>) -> std::process::ExitCode {
        tools::only_on_sumi("passwd")
    }
}

/// The accounts, through `/svc/accounts` and `privd`.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::io::{Stdin, Write};
    use std::os::sumi::terminal::{self, Terminal};
    use std::process::ExitCode;

    use sumi_accounts::{PASSWORD_MAX, PasswordLine, Zeroizing, read_password_line};
    use sumi_proto::accounts::{ChangeOwn, SetPassword};
    use sumi_proto::header::Header;
    use sumi_proto::privilege::ACCOUNTS_CHANGE;
    use sumi_proto::{CANCELLED, OK, Status, from_error};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{Error, Handle, call, deadline_after, handle_close, ns, privilege};
    use tools::secret::SecretBytes;

    /// Standard input, read past `std`'s buffer (final review M2): one for the program, so
    /// what was typed ahead is read by the next prompt.
    type Input = SecretBytes<Stdin>;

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

    /// The terminal with echo off while it lives (as it was after). Through `std`'s terminal,
    /// the program's own connection to its console job: no further connection is taken, so
    /// the console's limit of 16 a job cannot leave the echo on (review of Task 6, m-4).
    struct NoEcho {
        term: &'static Terminal,
        was: terminal::Modes,
    }

    impl NoEcho {
        /// Echo off, or why it cannot be: then no secret is read.
        fn new() -> Result<NoEcho, String> {
            let term = terminal::current().ok_or("no terminal")?;
            let was = term.modes().map_err(|e| e.to_string())?;
            term.set_modes(terminal::Modes { echo: false, ..was })
                .map_err(|e| e.to_string())?;
            Ok(NoEcho { term, was })
        }

        /// [`NoEcho::new`], or the exit status after saying why not.
        fn or_refuse() -> Result<NoEcho, ExitCode> {
            NoEcho::new().map_err(|e| {
                eprintln!("passwd: cannot turn echo off here: {e}");
                ExitCode::from(1)
            })
        }
    }

    impl Drop for NoEcho {
        fn drop(&mut self) {
            let _ = self.term.set_modes(self.was);
        }
    }

    /// Prints `prompt` and reads a line (without its end), cleared when dropped: `None` if the
    /// input ended, failed, or the line is longer than a password may be.
    fn read_secret(input: &mut Input, prompt: &str) -> Option<Zeroizing<Vec<u8>>> {
        print!("{prompt}");
        let _ = std::io::stdout().flush();
        // One buffer of the longest password and its line end, never grown: a growing one would
        // free earlier copies unzeroed (task 5 review M11, final re-review N5). Read past
        // `std`'s stdin buffer, which would keep a copy (final review M2).
        let read = read_password_line(input);
        // The newline was not echoed.
        println!();
        match read {
            Ok(PasswordLine::Line(line)) => Some(line),
            Ok(PasswordLine::TooLong) => {
                eprintln!("passwd: a password is at most {PASSWORD_MAX} bytes");
                None
            }
            Ok(PasswordLine::End) | Err(_) => None,
        }
    }

    /// The new password, typed twice the same (with echo off: the caller holds a [`NoEcho`]).
    fn new_password(input: &mut Input) -> Result<Zeroizing<Vec<u8>>, ExitCode> {
        let first = read_secret(input, "New password: ").ok_or(ExitCode::from(1))?;
        let again = read_secret(input, "New password again: ").ok_or(ExitCode::from(1))?;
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

    fn own(view: Handle, input: &mut Input) -> ExitCode {
        let quiet = match NoEcho::or_refuse() {
            Ok(q) => q,
            Err(code) => return code,
        };
        let Some(old) = read_secret(input, "Current password: ") else {
            return ExitCode::from(1);
        };
        let new = match new_password(input) {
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
                old: &old,
                new: &new,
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

    fn other(view: Handle, user: &str, input: &mut Input) -> ExitCode {
        // Echo goes off before the grant is asked (review of Task 6, N-1): the grant takes
        // as long as the user needs at the admin box, and a password typed early, before
        // this program's prompt, must not be shown either.
        let quiet = match NoEcho::or_refuse() {
            Ok(q) => q,
            Err(code) => return code,
        };
        let admin = match privilege::request(view, ACCOUNTS_CHANGE, user, deadline_after(GRANT_NS))
        {
            Ok(a) => a,
            Err(s) => {
                drop(quiet);
                return failed(user, s);
            }
        };
        let new = match new_password(input) {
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
                new: &new,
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

    /// Changes the password of `user`, or with `None` the caller's own.
    pub fn run(user: Option<&str>) -> ExitCode {
        let Some(view) = ns::root() else {
            eprintln!("passwd: no namespace");
            return ExitCode::from(3);
        };
        let mut input = SecretBytes::new(std::io::stdin());
        let code = match user {
            None => own(view, &mut input),
            Some(user) => other(view, user, &mut input),
        };
        let _ = handle_close(view);
        code
    }
}
