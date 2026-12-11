//! What `useradd`, `userdel` and `usermod` share on Sumi (phase 7.6 Task 2c; the model is
//! `passwd`'s `other`): ask `privd` for the grant of the action (the policy and the admin
//! box, which asks for **your** password), then send the one request on the one-use
//! connection it gave. `privd` takes the one-at-a-time lock when the policy allows the
//! request, before the box, so a second change is refused here (`BUSY`) with no box; the
//! session check of a removal comes after the password, on the grant (`BUSY` again, another
//! line: [`grant`] and the tools' own words tell them apart; pre-flight A6).

use std::process::ExitCode;

use sumi_proto::header::Header;
use sumi_proto::{BUSY, CANCELLED, NO_SPACE, OK, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{Error, Handle, call, deadline_after, handle_close, ns, privilege};

const SECOND: u64 = 1_000_000_000;
/// How long the grant may take: the user answers the admin box meanwhile.
const GRANT_NS: u64 = 300 * SECOND;
/// How long the request on the grant may take: `privd`'s steps (a home removed, `accountd`).
const CALL_NS: u64 = 60 * SECOND;

/// The namespace root; on failure the line and the exit status.
pub fn root(tool: &str) -> Result<Handle, ExitCode> {
    ns::root().ok_or_else(|| {
        eprintln!("{tool}: no namespace");
        ExitCode::from(3)
    })
}

/// The grant of `action` on `target`, asked of `privd` through `view`; or, on failure, the line
/// said and the exit status: 1 for a second change under way (no box was shown), 2 for a
/// refusal, a cancelled box or a line the box could not show, 3 for anything else.
pub fn grant(tool: &str, view: Handle, action: &str, target: &str) -> Result<Handle, ExitCode> {
    privilege::request(view, action, target, deadline_after(GRANT_NS)).map_err(|status| {
        if status == BUSY {
            eprintln!("{tool}: another account change is under way");
            ExitCode::from(1)
        } else if status == CANCELLED {
            eprintln!("{tool}: cancelled");
            ExitCode::from(2)
        } else if status == from_error(Error::AccessDenied) {
            eprintln!("{tool}: not allowed");
            ExitCode::from(2)
        } else if status == NO_SPACE {
            eprintln!("{tool}: too long to show in the box");
            ExitCode::from(2)
        } else {
            eprintln!("{tool}: {}", StatusName(status));
            ExitCode::from(3)
        }
    })
}

/// The one request on `grant`, which is closed: the status of the reply and its bytes.
pub fn send(grant: Handle, request: &mut [u8]) -> (Status, Vec<u8>) {
    let mut reply = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    let done = call(
        grant,
        request,
        &[],
        &mut reply,
        &mut [],
        deadline_after(CALL_NS),
    );
    let _ = handle_close(grant);
    match done {
        Ok(info) => {
            reply.truncate((info.bytes as usize).min(reply.len()));
            match Header::decode(&reply) {
                Ok(h) => (h.status, reply),
                Err(s) => (s, Vec::new()),
            }
        }
        Err(e) => (from_error(e), Vec::new()),
    }
}

/// The line for the statuses every tool answers alike, and the exit status: a refusal by the
/// grant 2, anything else 3. (`OK` and the statuses a tool words itself are its own.)
pub fn failed(tool: &str, status: Status) -> ExitCode {
    if status == OK {
        return ExitCode::SUCCESS;
    }
    if status == from_error(Error::AccessDenied) {
        eprintln!("{tool}: not allowed");
        ExitCode::from(2)
    } else {
        eprintln!("{tool}: {}", StatusName(status));
        ExitCode::from(3)
    }
}
