//! `usermod -G GROUPS NAME` and `usermod -aG GROUPS NAME`: set the groups of a user (phase 7.6
//! spec §5.2; ruling 76-C8 I3). `-G` makes GROUPS (comma separated; empty for none) the
//! supplementary groups, `-aG` adds them to the user's. The primary group needs no listing.
//!
//! The name and every group are checked, and the user and the groups looked up on
//! `/svc/accounts`, before `privd` is asked: an unknown user or group, a system account and a
//! 17th group (at most 16, the primary group included) are refused at once, with no box. Then
//! `privd`'s grant `accounts.groups NAME LIST` (`-` for none) and one `SET_GROUPS` on it with
//! exactly that list.
//!
//! Exit codes: 0 done; 1 refused by the system; 2 a bad command line or name, or refused or
//! cancelled at the box; 3 something failed (on the Mac, which has no accounts, always).

use std::process::ExitCode;

use tools::specs;
use tools::system::bad_name;

fn main() -> ExitCode {
    let args = specs::USERMOD.args();
    let [name] = &args.operands[..] else {
        specs::USERMOD.usage_error(if args.operands.is_empty() {
            "missing operand"
        } else {
            "too many operands"
        });
    };
    let Some(list) = args.value("G") else {
        specs::USERMOD.usage_error("-G GROUPS (or -aG GROUPS) is needed");
    };
    if let Some(line) = bad_name("usermod", name, "user") {
        eprintln!("{line}");
        return ExitCode::from(2);
    }
    let given: Vec<&str> = if list.is_empty() {
        Vec::new()
    } else {
        list.split(',').collect()
    };
    for group in &given {
        if let Some(line) = bad_name("usermod", group, "group") {
            eprintln!("{line}");
            return ExitCode::from(2);
        }
    }
    sumi::run(name, &given, args.has("a"))
}

/// The Mac has no accounts to change.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &str, _: &[&str], _: bool) -> std::process::ExitCode {
        tools::only_on_sumi("usermod")
    }
}

#[cfg(target_os = "sumi")]
mod sumi {
    use std::process::ExitCode;

    use sumi_proto::accounts::SetGroups;
    use sumi_proto::privilege::ACCOUNTS_GROUPS;
    use sumi_proto::{NO_SPACE, NOT_FOUND, OK, from_error};
    use sumi_rt::{Error, handle_close};
    use tools::account;
    use tools::platform::{Lookup, Names};
    use tools::system::{
        PERSISTENCE, current_groups, groups_after, system_refusal, too_many_groups,
    };

    pub fn run(name: &str, given: &[&str], append: bool) -> ExitCode {
        let mut names = Names::new();
        let user = match names.user_named(name) {
            Lookup::Found(user) => user,
            Lookup::Absent => {
                eprintln!("usermod: no user {name}");
                return ExitCode::from(1);
            }
            Lookup::NoAnswer => {
                eprintln!("usermod: /svc/accounts: no answer");
                return ExitCode::from(3);
            }
        };
        if let Some(line) = system_refusal("usermod", name, user.uid) {
            eprintln!("{line}");
            return ExitCode::from(1);
        }
        // The groups the user is in besides its primary one (`GROUPS_OF` lists the primary
        // first and includes it: pre-flight A6).
        let gids = names.groups_of(user.uid);
        let Some((primary, current)) =
            current_groups(user.gid, gids.as_deref(), |gid| names.group_name(gid))
        else {
            eprintln!("usermod: /svc/accounts: no answer");
            return ExitCode::from(3);
        };
        let primary = Some(primary);
        for group in given {
            if primary.as_deref() == Some(group) || current.iter().any(|c| c == group) {
                continue;
            }
            match names.group_named(group) {
                Lookup::Found(()) => {}
                Lookup::Absent => {
                    eprintln!("usermod: no group {group}");
                    return ExitCode::from(1);
                }
                Lookup::NoAnswer => {
                    eprintln!("usermod: /svc/accounts: no answer");
                    return ExitCode::from(3);
                }
            }
        }
        let current: Vec<&str> = current.iter().map(String::as_str).collect();
        let mut list = groups_after(&current, given, append);
        // The primary group needs no listing, and counts once.
        list.retain(|g| primary.as_deref() != Some(g.as_str()));
        if let Some(line) = too_many_groups(name, list.len()) {
            eprintln!("{line}");
            return ExitCode::from(1);
        }
        let shown = if list.is_empty() {
            "-".to_owned()
        } else {
            list.join(",")
        };
        let view = match account::root("usermod") {
            Ok(v) => v,
            Err(code) => return code,
        };
        let granted = account::grant("usermod", view, ACCOUNTS_GROUPS, &format!("{name} {shown}"));
        let _ = handle_close(view);
        let grant = match granted {
            Ok(g) => g,
            Err(code) => return code,
        };
        let groups: Vec<&str> = list.iter().map(String::as_str).collect();
        let mut request = vec![0u8; 1024];
        let n = match (SetGroups { name, groups }).encode(&mut request) {
            Ok(n) => n,
            Err(s) => {
                let _ = handle_close(grant);
                return account::failed("usermod", s);
            }
        };
        let (status, _) = account::send(grant, &mut request[..n]);
        match status {
            OK => {
                println!(
                    "usermod: groups of {name} set to {}",
                    if list.is_empty() {
                        "none".to_owned()
                    } else {
                        list.join(", ")
                    }
                );
                println!("{PERSISTENCE}");
                ExitCode::SUCCESS
            }
            NOT_FOUND => {
                eprintln!("usermod: no such user or group");
                ExitCode::from(1)
            }
            NO_SPACE => {
                // `accountd`'s `Full`: more groups than a user holds, or a group's member list
                // full. The first is checked above, so this is a race or the second.
                eprintln!("usermod: no room for that (a group has all the members it can hold)");
                ExitCode::from(1)
            }
            s if s == from_error(Error::Invalid) => {
                eprintln!("usermod: refused (a system account, or a group twice)");
                ExitCode::from(1)
            }
            s => account::failed("usermod", s),
        }
    }
}
