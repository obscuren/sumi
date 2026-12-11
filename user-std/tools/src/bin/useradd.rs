//! `useradd NAME [-c FULL_NAME]`: add a user (phase 7.6 spec §5.2; ruling 76-C8).
//!
//! The name is checked, and looked up on `/svc/accounts` (a user or a group of that name is
//! refused: `useradd: bob exists`, `useradd: a group named admin exists`), **before** `privd`
//! is asked: no admin types a password for a request that cannot work. Then `privd`'s grant
//! `accounts.add NAME` (the policy and the admin box) and one `ADD_USER` on it, with uid and
//! gid 0 (`accountd` picks), the home `/home/NAME` and the shell `/bin/fude`; `privd` makes
//! the home. There is no `-G`: `usermod -aG` adds groups, and `passwd NAME` sets a password.
//!
//! Exit codes: 0 added; 1 refused by the system (the name taken, another change under way);
//! 2 a bad command line or name, or refused or cancelled at the box; 3 something failed (on
//! the Mac, which has no accounts, always).

use std::process::ExitCode;

use tools::specs;
use tools::system::bad_name;

fn main() -> ExitCode {
    let args = specs::USERADD.args();
    let [name] = &args.operands[..] else {
        specs::USERADD.usage_error(if args.operands.is_empty() {
            "missing operand"
        } else {
            "too many operands"
        });
    };
    if let Some(line) = bad_name("useradd", name, "user") {
        eprintln!("{line}");
        return ExitCode::from(2);
    }
    let full_name = args.value("c").unwrap_or("");
    if !sumi_accounts::files::valid_full_name(full_name) {
        eprintln!(
            "useradd: invalid full name (at most 255 bytes; no ':' and no control character)"
        );
        return ExitCode::from(2);
    }
    sumi::run(name, full_name)
}

/// The Mac has no accounts to add to.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &str, _: &str) -> std::process::ExitCode {
        tools::only_on_sumi("useradd")
    }
}

#[cfg(target_os = "sumi")]
mod sumi {
    use std::process::ExitCode;

    use sumi_accounts::PICK;
    use sumi_proto::accounts::{AddUser, User, UserReply};
    use sumi_proto::privilege::ACCOUNTS_ADD;
    use sumi_proto::{EXISTS, OK};
    use sumi_rt::handle_close;
    use tools::account;
    use tools::platform::{Lookup, Names};
    use tools::system::{NEW_USER_SHELL, PERSISTENCE, add_refusal, home_of};

    pub fn run(name: &str, full_name: &str) -> ExitCode {
        let mut names = Names::new();
        fn exists<T>(found: Lookup<T>) -> Result<bool, ExitCode> {
            match found {
                Lookup::Found(_) => Ok(true),
                Lookup::Absent => Ok(false),
                Lookup::NoAnswer => {
                    eprintln!("useradd: /svc/accounts: no answer");
                    Err(ExitCode::from(3))
                }
            }
        }
        let user = match exists(names.user_named(name)) {
            Ok(b) => b,
            Err(code) => return code,
        };
        let group = match exists(names.group_named(name)) {
            Ok(b) => b,
            Err(code) => return code,
        };
        if let Some(line) = add_refusal(name, user, group) {
            eprintln!("{line}");
            return ExitCode::from(1);
        }
        let view = match account::root("useradd") {
            Ok(v) => v,
            Err(code) => return code,
        };
        let granted = account::grant("useradd", view, ACCOUNTS_ADD, name);
        let _ = handle_close(view);
        let grant = match granted {
            Ok(g) => g,
            Err(code) => return code,
        };
        let home = home_of(name);
        let mut request = vec![0u8; 1024];
        let n = match (AddUser {
            user: User {
                name,
                uid: PICK,
                gid: PICK,
                full_name,
                home: &home,
                shell: NEW_USER_SHELL,
            },
        })
        .encode(&mut request)
        {
            Ok(n) => n,
            Err(s) => {
                let _ = handle_close(grant);
                return account::failed("useradd", s);
            }
        };
        let (status, reply) = account::send(grant, &mut request[..n]);
        if status == EXISTS {
            // After the box the status does not say which: a user or group made meanwhile, a home
            // or files left by an earlier user (`MAKE_HOME`).
            eprintln!("useradd: {name} exists, or /home/{name} is left from an earlier user");
            return ExitCode::from(1);
        }
        if status != OK {
            return account::failed("useradd", status);
        }
        let Ok(added) = UserReply::decode(&reply) else {
            eprintln!("useradd: no answer to say which uid");
            return ExitCode::from(3);
        };
        println!(
            "useradd: added {name} (uid {}); set a password with passwd {name}",
            added.user.uid
        );
        println!("{PERSISTENCE}");
        ExitCode::SUCCESS
    }
}
