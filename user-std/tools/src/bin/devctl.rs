//! `devctl`: the drivers (consoles spec §16.5; plan 7d Task 5).
//!
//! - `devctl list`: each driver's name, device, state, restarts and pid (`LIST` on
//!   `/svc/devices`, which anyone may ask).
//! - `devctl restart <name>`: asks `privd` for a one-use grant (`devices.restart <name>`: the
//!   policy, then the admin box), then `RESTART` on it; prints `restarted <name>`.
//!
//! Its command line is `sumi-args`' (plan 7e Task 6: moved into the tools, with `--help` and a
//! completion file).
//!
//! Exit codes: 0 done; 2 a bad command line, or refused or cancelled; 3 something failed (on
//! the Mac, which has no drivers to ask, always).

use std::process::ExitCode;

use tools::specs;

/// What the command line asks for.
#[cfg_attr(not(target_os = "sumi"), allow(dead_code))]
enum Asked<'a> {
    List,
    Restart(&'a str),
}

fn main() -> ExitCode {
    let args = specs::DEVCTL.args();
    let operands: Vec<&str> = args.operands.iter().map(String::as_str).collect();
    let asked = match operands.as_slice() {
        ["list"] => Asked::List,
        ["restart", name] => Asked::Restart(name),
        _ => specs::DEVCTL.usage_error("list or restart NAME"),
    };
    sumi::run(&asked)
}

/// The Mac has no drivers to ask.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &super::Asked<'_>) -> std::process::ExitCode {
        tools::only_on_sumi("devctl")
    }
}

/// The drivers, through `devd` and `privd`.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::process::ExitCode;

    use sumi_proto::devices::{GAVE_UP, List, ListReply, RESTARTING};
    use sumi_proto::header::Header;
    use sumi_proto::privilege::DEVICES_RESTART;
    use sumi_proto::{CANCELLED, OK, Status, from_error};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{Error, Handle, call, deadline_after, handle_close, ns, privilege};

    use super::Asked;

    const SECOND: u64 = 1_000_000_000;
    /// How long `devd` may take to answer.
    const CALL_NS: u64 = 5 * SECOND;
    /// How long the grant may take: the user answers the admin box meanwhile.
    const GRANT_NS: u64 = 300 * SECOND;

    /// What a refusal says, and its exit code.
    fn refused(what: &str, status: Status) -> ExitCode {
        if status == CANCELLED {
            eprintln!("devctl: {what}: cancelled");
            ExitCode::from(2)
        } else if status == from_error(Error::AccessDenied) {
            eprintln!("devctl: {what}: not allowed");
            ExitCode::from(2)
        } else {
            eprintln!("devctl: {what}: {}", StatusName(status));
            ExitCode::from(3)
        }
    }

    fn list(view: Handle) -> ExitCode {
        let (conn, _) = match ns::open(view, "/svc/devices", 0, deadline_after(CALL_NS)) {
            Ok(c) => c,
            Err(s) => return refused("/svc/devices", s),
        };
        let mut request = [0u8; 64];
        let mut reply = vec![0u8; sumi_abi::MSG_MAX_BYTES];
        let asked = List.encode(&mut request).and_then(|len| {
            call(
                conn,
                &mut request[..len],
                &[],
                &mut reply,
                &mut [],
                deadline_after(CALL_NS),
            )
            .map_err(from_error)
        });
        let _ = handle_close(conn);
        let info = match asked {
            Ok(i) => i,
            Err(s) => return refused("list", s),
        };
        let reply = &reply[..(info.bytes as usize).min(reply.len())];
        let entries = match ListReply::decode(reply) {
            Ok(r) => r.entries,
            Err(_) => {
                let status = Header::decode(reply).map_or_else(|s| s, |h| h.status);
                return refused(
                    "list",
                    if status == OK {
                        sumi_proto::BAD_MESSAGE
                    } else {
                        status
                    },
                );
            }
        };
        println!(
            "{:<12} {:<28} {:<10} {:>8} {:>6}",
            "NAME", "DEVICE", "STATE", "RESTARTS", "PID"
        );
        for e in entries {
            let state = match e.state {
                RESTARTING => "restarting",
                GAVE_UP => "gave up",
                _ => "running",
            };
            println!(
                "{:<12} {:<28} {:<10} {:>8} {:>6}",
                e.name, e.device, state, e.restarts, e.pid
            );
        }
        ExitCode::SUCCESS
    }

    fn restart(view: Handle, name: &str) -> ExitCode {
        let grant = match privilege::request(view, DEVICES_RESTART, name, deadline_after(GRANT_NS))
        {
            Ok(g) => g,
            Err(s) => return refused(name, s),
        };
        let status = privilege::restart(grant, name, deadline_after(CALL_NS));
        let _ = handle_close(grant);
        if status != OK {
            return refused(name, status);
        }
        println!("restarted {name}");
        ExitCode::SUCCESS
    }

    /// Does what `asked` says.
    pub fn run(asked: &Asked<'_>) -> ExitCode {
        let Some(view) = ns::root() else {
            eprintln!("devctl: no namespace");
            return ExitCode::from(3);
        };
        let code = match *asked {
            Asked::List => list(view),
            Asked::Restart(name) => restart(view, name),
        };
        let _ = handle_close(view);
        code
    }
}
