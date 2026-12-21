//! `net`: the network's state and settings (phase 11 spec §5.6; milestone 4 Task 7).
//!
//! - `net` prints a summary; `net if`, `net route`, `net dns`, `net sockets` (this app's; `-a`
//!   every app's, a snapshot from `privd` after the admin box) and `net grants` print one part.
//!   They ask `netd` on `/svc/net`, as anyone may.
//! - `net dhcp`, `net static`, `net up`, `net down`, `net renew` and `net save` change the
//!   settings: `privd`'s grant `net.configure IFACE` (the policy, then the admin box), the
//!   request on it, then the interface's line and the `settings:` line. A change lasts until
//!   reboot; `net save` keeps it.
//!
//! What it reads, shows and sends is [`tools::net`], shared with `ifconfig`.
//!
//! Exit codes: 0 done; 1 refused, cancelled or failed; 2 a bad command line, addresses
//! included; 3 on the Mac, which has no `netd`, always.

use std::process::ExitCode;

use tools::net::{Change, parse_change};
use tools::specs;

/// What the command line asks for.
#[cfg_attr(not(target_os = "sumi"), allow(dead_code))]
enum Asked {
    Summary,
    Interfaces,
    Route,
    Dns,
    Sockets { every_app: bool },
    Grants,
    Change(Change),
}

fn main() -> ExitCode {
    let args = specs::NET.args();
    let words: Vec<&str> = args.operands.iter().map(String::as_str).collect();
    let every_app = args.has("a");
    if every_app && words != ["sockets"] {
        specs::NET.usage_error("-a goes with sockets only");
    }
    let asked = match words.as_slice() {
        [] => Asked::Summary,
        ["if"] => Asked::Interfaces,
        ["route"] => Asked::Route,
        ["dns"] => Asked::Dns,
        ["sockets"] => Asked::Sockets { every_app },
        ["grants"] => Asked::Grants,
        [show @ ("if" | "route" | "dns" | "sockets" | "grants"), ..] => {
            specs::NET.usage_error(&format!("{show}: nothing goes after it"))
        }
        words => match parse_change(words) {
            Ok(change) => Asked::Change(change),
            Err(why) => specs::NET.usage_error(&why),
        },
    };
    sumi::run(&asked)
}

/// The Mac has no `netd` to ask.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &super::Asked) -> std::process::ExitCode {
        tools::only_on_sumi("net")
    }
}

/// The network, through `netd` and `privd`.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::process::ExitCode;

    use tools::Out;
    use tools::net::{
        Client, NetOps, run_change, show_dns, show_every_socket, show_grants, show_interfaces,
        show_route, show_sockets, show_summary,
    };

    use super::Asked;

    /// Does what `asked` says.
    pub fn run(asked: &Asked) -> ExitCode {
        let mut client = match Client::new() {
            Ok(client) => client,
            Err(why) => return failed(&why),
        };
        let shown = match asked {
            Asked::Summary => client.status().map(|s| show_summary(&s)),
            Asked::Interfaces => client.status().map(|s| show_interfaces(&s)),
            Asked::Route => client.status().map(|s| show_route(&s)),
            Asked::Dns => client.status().map(|s| show_dns(&s)),
            Asked::Sockets { every_app: false } => client.sockets().map(|l| show_sockets(&l)),
            Asked::Sockets { every_app: true } => {
                client.every_socket().map(|l| show_every_socket(&l))
            }
            Asked::Grants => client.grants().map(|l| show_grants(&l)),
            Asked::Change(change) => {
                // Buffered, so that `Out` alone decides what a closed standard output means.
                let mut text = Vec::new();
                let code = run_change(change, &mut client, &mut text);
                Out::new("net").put(&text);
                return ExitCode::from(u8::from(code != 0));
            }
        };
        match shown {
            Ok(text) => {
                Out::new("net").put(text.as_bytes());
                ExitCode::SUCCESS
            }
            Err(why) => failed(&why),
        }
    }

    fn failed(why: &str) -> ExitCode {
        eprintln!("net: {why}");
        ExitCode::from(1)
    }
}
