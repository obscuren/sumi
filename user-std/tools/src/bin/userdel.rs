//! `userdel [-r] NAME`: remove a user (phase 7.6 spec §5.2; rulings 76-C2, 76-C8).
//!
//! The name is checked and looked up on `/svc/accounts` before `privd` is asked: an unknown
//! user (`userdel: no user bob`) and a system account (uid under 1000, or 65534: a property of
//! the target) are refused at once, with no box. Then `privd`'s grant `accounts.remove NAME`
//! (`NAME -r` with `-r`) and one `REMOVE_USER` on it. After the password `privd` looks for
//! the user's sessions (`userdel: bob is logged in`) and for files in the home (`userdel:
//! /home/bob holds files; nothing removed (userdel -r removes them)`; the skeleton alone is
//! no files). A user's own files are never removed without `-r` (ruling 76-C2).
//!
//! Exit codes: 0 removed; 1 refused by the system; 2 a bad command line or name, or refused or
//! cancelled at the box; 3 something failed (on the Mac, which has no accounts, always).

use std::process::ExitCode;

use tools::specs;
use tools::system::bad_name;

fn main() -> ExitCode {
    let args = specs::USERDEL.args();
    let [name] = &args.operands[..] else {
        specs::USERDEL.usage_error(if args.operands.is_empty() {
            "missing operand"
        } else {
            "too many operands"
        });
    };
    if let Some(line) = bad_name("userdel", name, "user") {
        eprintln!("{line}");
        return ExitCode::from(2);
    }
    sumi::run(name, args.has("r"))
}

/// The Mac has no accounts to remove.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &str, _: bool) -> std::process::ExitCode {
        tools::only_on_sumi("userdel")
    }
}

#[cfg(target_os = "sumi")]
mod sumi {
    use std::process::ExitCode;

    use sumi_proto::accounts::RemoveUser;
    use sumi_proto::privilege::ACCOUNTS_REMOVE;
    use sumi_proto::{BUSY, NOT_EMPTY, NOT_FOUND, OK, from_error};
    use sumi_rt::{Error, handle_close};
    use tools::account;
    use tools::platform::{Lookup, Names};
    use tools::system::system_refusal;

    pub fn run(name: &str, files: bool) -> ExitCode {
        match Names::new().user_named(name) {
            Lookup::Found(user) => {
                if let Some(line) = system_refusal("userdel", name, user.uid) {
                    eprintln!("{line}");
                    return ExitCode::from(1);
                }
            }
            Lookup::Absent => {
                eprintln!("userdel: no user {name}");
                return ExitCode::from(1);
            }
            Lookup::NoAnswer => {
                eprintln!("userdel: /svc/accounts: no answer");
                return ExitCode::from(3);
            }
        }
        let view = match account::root("userdel") {
            Ok(v) => v,
            Err(code) => return code,
        };
        let target = if files {
            format!("{name} -r")
        } else {
            name.to_owned()
        };
        let granted = account::grant("userdel", view, ACCOUNTS_REMOVE, &target);
        let _ = handle_close(view);
        let grant = match granted {
            Ok(g) => g,
            Err(code) => return code,
        };
        let mut request = vec![0u8; 256];
        let n = match (RemoveUser { name }).encode(&mut request) {
            Ok(n) => n,
            Err(s) => {
                let _ = handle_close(grant);
                return account::failed("userdel", s);
            }
        };
        let (status, _) = account::send(grant, &mut request[..n]);
        let refused = |line: String| {
            eprintln!("{line}");
            ExitCode::from(1)
        };
        match status {
            OK => {
                println!(
                    "userdel: removed {name}{}",
                    if files { " and his files" } else { "" }
                );
                ExitCode::SUCCESS
            }
            // The session check follows the password (spec §5.2 step 3).
            // `BUSY` is also `privd` with no worker to spare: the line says both.
            BUSY => refused(format!(
                "userdel: {name} is logged in (or the system is busy); nothing removed"
            )),
            sumi_proto::HAS_HISTORY => refused(format!(
                "userdel: /home/{name} has saved history. Check kura snap --list home/{name} before retrying"
            )),
            NOT_EMPTY => refused(format!(
                "userdel: /home/{name} holds files; nothing removed (userdel -r removes them)"
            )),
            NOT_FOUND => refused(format!("userdel: no user {name}")),
            s if s == from_error(Error::Invalid) => {
                refused(format!("userdel: {name} is a system account"))
            }
            s => account::failed("userdel", s),
        }
    }
}
