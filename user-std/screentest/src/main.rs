//! The consoles boot's check that a screen program cannot mark a screen (invariant D8; plan 7c
//! Task 4, cut down in Task 5, when `consoled` took the screens): run as `markcheck` in the
//! consoles' supervisor, whose view keeps `/svc/display` but never `/admin/display/marks`.
//!
//! On a screen connection (`/svc/display`, opened with `open_wait` while `dispd` is not
//! there) `SetMark` is answered `AccessDenied` (`from_error(Error::AccessDenied)`, ruling H4),
//! and `/admin/display/marks` is not in its view (`NOT_FOUND`). Then it logs `mark refused`
//! and exits with 0; otherwise it logs `mark check FAILED: …` and exits with 2.
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 the check failed.

use std::process::ExitCode;

use sumi_proto::header::Header;
use sumi_proto::screen::{MARK_LOGIN, SetMark};
use sumi_proto::{NOT_FOUND, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{Error, Handle, bootstrap, call, deadline_after, debug_format, handle_close, ns};

const SECOND: u64 = 1_000_000_000;
/// How long one wait for `/svc/display` or an answer may take.
const WAIT_NS: u64 = 10 * SECOND;
/// The pause before `/svc/display` is opened again after an open failed.
const RETRY_MS: u64 = 50;
const DISPLAY: &str = "/svc/display";
const MARKS: &str = "/admin/display/marks";

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// The status of a bare reply header.
fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// Opens `/svc/display`, waiting as long as it takes (`dispd` may be starting again).
fn display(log: Handle, view: Handle) -> Handle {
    let mut said = false;
    loop {
        match ns::open_wait(view, DISPLAY, 0, deadline_after(WAIT_NS)) {
            Ok((conn, _)) => return conn,
            Err(s) => {
                if !said {
                    said = true;
                    let _ = debug_format(log, format_args!("no {DISPLAY} yet: {}", StatusName(s)));
                }
                // `open_wait` waits only on `NOT_FOUND` and `UNAVAILABLE`: never spin.
                std::thread::sleep(std::time::Duration::from_millis(RETRY_MS));
            }
        }
    }
}

/// The checks (invariant D8): `Err` says what was wrong.
fn marks_refused(view: Handle, conn: Handle) -> Result<(), String> {
    let mut request = [0u8; 64];
    let len = SetMark {
        ticket: [0; 16],
        mark: MARK_LOGIN,
    }
    .encode(&mut request)
    .map_err(|s| format!("SetMark: {}", StatusName(s)))?;
    let mut reply = [0u8; 64];
    let info = call(
        conn,
        &mut request[..len],
        &[],
        &mut reply,
        &mut [],
        deadline_after(WAIT_NS),
    )
    .map_err(|e| format!("SetMark on {DISPLAY}: {e:?}"))?;
    let status = status_of(&reply[..(info.bytes as usize).min(reply.len())]);
    if status != from_error(Error::AccessDenied) {
        return Err(format!(
            "SetMark on {DISPLAY} answered {}",
            StatusName(status)
        ));
    }
    match ns::open(view, MARKS, 0, deadline_after(WAIT_NS)) {
        Err(s) if s == NOT_FOUND => Ok(()),
        Err(s) => Err(format!("{MARKS}: {}", StatusName(s))),
        Ok((marks, _)) => {
            close(&[marks]);
            Err(format!("{MARKS} opened"))
        }
    }
}

fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let Some(view) = boot.take("ns") else {
        let _ = debug_format(log, format_args!("no ns"));
        return ExitCode::from(1);
    };
    let conn = display(log, view);
    let checked = marks_refused(view, conn);
    close(&[conn]);
    match checked {
        Ok(()) => {
            let _ = debug_format(log, format_args!("mark refused"));
            ExitCode::SUCCESS
        }
        Err(why) => {
            let _ = debug_format(log, format_args!("mark check FAILED: {why}"));
            ExitCode::from(2)
        }
    }
}
