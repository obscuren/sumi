//! `ps [-a]` (phase 7.6 spec §5.4): the processes of your session, `PID MEM TIME COMMAND`
//! ([`tools::ps::table`]). The session is the `session` handle the shell gives every program
//! it starts unnarrowed (a `READ` handle on the session's job); without one (a program a
//! service started, one narrowed by `only`, or under `sudo fude`, where `privd` gives root
//! programs none) `ps` lists its own job's subtree. `-a` lists every process on the system with
//! its user (`/svc/accounts`' names, a number for a uid with none), as `privd` answers
//! `processes.list` after the admin box: a snapshot, never a handle.
//!
//! Exit status: 0 listed, 1 nothing to list from (no handle: `sudo ps`, which says to use
//! `-a`; or the kernel refused), 2 `-a`
//! refused (the policy, a wrong password, the box cancelled), 3 anything else.

use std::process::ExitCode;

use tools::platform::{self, Names};
use tools::ps::table;
use tools::{Out, no_operands, reason, specs};

fn main() -> ExitCode {
    let args = specs::PS.args();
    no_operands(&specs::PS, &args);
    let lines = if args.has("a") {
        let infos = match platform::every_process() {
            Ok(infos) => infos,
            Err(not) => {
                eprintln!("ps: {}", not.why);
                return ExitCode::from(not.code);
            }
        };
        let mut names = Names::new();
        let mut user = |uid: u32| Some(names.user(uid).to_owned());
        table(&infos, Some(&mut user))
    } else {
        match platform::own_processes() {
            Ok(infos) => table(&infos, None),
            Err(e) => {
                eprintln!("ps: {}", reason(&e));
                return ExitCode::from(1);
            }
        }
    };
    let mut out = Out::new("ps");
    for line in lines {
        out.line(line.as_bytes());
    }
    out.flush();
    ExitCode::SUCCESS
}
