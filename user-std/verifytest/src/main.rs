//! The login boot's check of the verify connection (plan 7d Task 2, ruling K8; Task 4 leaves it
//! only these, as `logind` now logs in and `sessiontest` runs the file and `CHANGE_OWN` cases
//! in the sessions). Its view keeps `/boot` and `/admin/accounts/verify`.
//!
//! 1. On `/admin/accounts/verify`: `VERIFY` of `test` with its password (the test fixture's,
//!    `user/testconf/accounts`) is `OK` with uid 1000 and groups `[1000, 10]` (its own and
//!    `admin`): it logs `verify ok uid 1000`. With a wrong password it is `AccessDenied`: it
//!    logs `verify denied`.
//! 2. The hash file is nowhere under `/boot` (invariant A1): opening
//!    `/boot/private/accountd/hashes` and `/boot/private` are both `NOT_FOUND`; it logs
//!    `hashes hidden`.
//!
//! Any failure is logged as `FAILED: …` (a fail-on line of the login boot).

use std::process::ExitCode;

use sumi_proto::accounts::{Verify, VerifyReply};
use sumi_proto::header::Header;
use sumi_proto::{NOT_FOUND, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{Error, Handle, bootstrap, call, deadline_after, debug_format, handle_close, ns};

const SECOND: u64 = 1_000_000_000;
/// How long an open or a request may take (a check may wait for the rate limit, and Argon2
/// under emulation takes most of a second).
const ANSWER_NS: u64 = 30 * SECOND;
/// The test fixture's password (`user/testconf/accounts`; a test value, not a secret).
const TEST_PASSWORD: &[u8] = b"sumi-test-password";
const VERIFY_PATH: &str = "/admin/accounts/verify";

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// Sends `request` on `conn` and returns the reply's bytes.
fn ask(conn: Handle, request: &mut [u8]) -> Result<Vec<u8>, String> {
    let mut reply = vec![0u8; 4096];
    let info = call(
        conn,
        request,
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

/// The checks.
fn checks(log: Handle, view: Handle) -> Result<(), String> {
    let say = |args: std::fmt::Arguments| {
        let _ = debug_format(log, args);
    };
    // 1. VERIFY.
    let (verify, _) = ns::open_wait(view, VERIFY_PATH, 0, deadline_after(ANSWER_NS))
        .map_err(|s| format!("cannot open {VERIFY_PATH}: {}", StatusName(s)))?;
    let checked = (|| {
        let mut request = encode(|b| {
            Verify {
                name: "test",
                password: TEST_PASSWORD,
            }
            .encode(b)
        })?;
        let reply = ask(verify, &mut request)?;
        let ok = VerifyReply::decode(&reply)
            .map_err(|_| format!("verify test: {}", StatusName(status_of(&reply))))?;
        if (ok.user.name, ok.user.uid, ok.groups.as_slice()) != ("test", 1000, &[1000, 10][..]) {
            return Err(format!(
                "verify test: {} uid {} groups {:?}",
                ok.user.name, ok.user.uid, ok.groups
            ));
        }
        say(format_args!(
            "verify ok uid {} groups {:?}",
            ok.user.uid, ok.groups
        ));
        let mut request = encode(|b| {
            Verify {
                name: "test",
                password: b"not-the-password",
            }
            .encode(b)
        })?;
        let reply = ask(verify, &mut request)?;
        match status_of(&reply) {
            s if s == from_error(Error::AccessDenied) => {
                say(format_args!("verify denied"));
                Ok(())
            }
            s => Err(format!("wrong password: {}", StatusName(s))),
        }
    })();
    close(&[verify]);
    checked?;

    // 2. The hash file is not served.
    for path in ["/boot/private/accountd/hashes", "/boot/private"] {
        match ns::open(view, path, 0, deadline_after(ANSWER_NS)) {
            Err(s) if s == NOT_FOUND => {}
            Err(s) => return Err(format!("{path}: {}", StatusName(s))),
            Ok((conn, _)) => {
                close(&[conn]);
                return Err(format!("{path} opened"));
            }
        }
    }
    say(format_args!("hashes hidden"));
    Ok(())
}

fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let result = match ns::root() {
        Some(view) => checks(log, view),
        None => Err("no namespace".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            let _ = debug_format(log, format_args!("FAILED: {why}"));
            ExitCode::from(2)
        }
    }
}
