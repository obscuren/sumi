//! `host NAME`: a name's addresses, in the shape of BIND's `host` (phase 11 spec §5.6;
//! milestone 4 Task 9). It asks `dnsd` on `/svc/dns`, which looks in `/etc/hosts` and its cache
//! first and gives up after 12 s.
//!
//! What it reads and prints is [`tools::host`]. Exit codes: 0 found; 1 not found, or it could
//! not be looked up; 2 a bad command line; 3 on the Mac, which has no `dnsd`, always.

use std::process::ExitCode;

use tools::{host, specs};

fn main() -> ExitCode {
    match host::name(&specs::HOST.args()) {
        Ok(name) => sumi::run(&name),
        Err(why) => specs::HOST.usage_error(&why),
    }
}

/// The Mac has no `dnsd` to ask.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &str) -> std::process::ExitCode {
        tools::only_on_sumi("host")
    }
}

/// The lookup, through `dnsd`.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::process::ExitCode;

    use sumi_net::{Kernel, Sys, resolve};
    use sumi_proto::dns::TIMEOUT_DEFAULT_MS;
    use sumi_rt::{deadline_after, ns};
    use tools::{Out, host};

    /// Looks `name` up and prints what came of it.
    pub fn run(name: &str) -> ExitCode {
        let Some(view) = ns::root() else {
            return failed("no namespace");
        };
        let deadline = deadline_after(u64::from(TIMEOUT_DEFAULT_MS) * 1_000_000);
        let answer = resolve(Sys, view, name, deadline);
        Sys.close(view);
        match host::show(name, &answer) {
            Ok((text, code)) => {
                Out::new("host").put(text.as_bytes());
                ExitCode::from(code)
            }
            Err(why) => failed(&why),
        }
    }

    fn failed(why: &str) -> ExitCode {
        eprintln!("host: {why}");
        ExitCode::from(1)
    }
}
