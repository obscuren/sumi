//! `ping`: echo requests to a host, in FreeBSD's shape (phase 11 spec §5.6; milestone 4
//! Task 9). A documented subset of FreeBSD's.
//!
//! `ping HOST` sends one request a second until stopped, or `-c` of them, and shows each reply
//! and then the statistics. Ctrl+C ends it with the statistics too: it handles interrupts
//! (`std::os::sumi::interrupt`), so its pipeline is not killed; a second Ctrl+C kills it. The
//! requests go through `netd` on `/svc/net`, and a name's address comes from `dnsd`.
//!
//! What it reads, prints and does is [`tools::ping`]. Exit codes: 0 a reply came; 2 none did;
//! 64 a bad command line, addresses included; 68 an unknown host; 69 no network service; 3 on
//! the Mac, which has no `netd`, always.

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

use std::process::ExitCode;

use sumi_args::Usage;
use tools::ping::{EXIT_USAGE, parse};
use tools::specs::PING;

fn main() -> ExitCode {
    let args: Result<Vec<String>, _> = std::env::args_os()
        .skip(1)
        .map(std::ffi::OsString::into_string)
        .collect();
    let asked = match args {
        Ok(args) => parse(args.into_iter()),
        Err(arg) => Err(Usage::Error(format!(
            "not UTF-8: {}",
            arg.to_string_lossy()
        ))),
    };
    match asked {
        Ok(asked) => sumi::run(&asked),
        Err(Usage::Help) => {
            print!("{}", PING.help());
            ExitCode::SUCCESS
        }
        // `Spec::usage_error`'s text, with BSD's exit code.
        Err(Usage::Error(what)) => {
            eprintln!(
                "ping: {what}\n{}\nTry 'ping --help' for more.",
                PING.usage()
            );
            ExitCode::from(EXIT_USAGE)
        }
    }
}

/// The Mac has no `netd` to ask.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &tools::ping::Asked) -> std::process::ExitCode {
        tools::only_on_sumi("ping")
    }
}

/// The network, through `netd` and `dnsd`.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::os::sumi::interrupt::on_interrupt;
    use std::process::ExitCode;
    use std::sync::{Arc, Mutex};

    use tools::Out;
    use tools::host_port::Target;
    use tools::ping::{
        Asked, Client, EXIT_NO_HOST, EXIT_NO_SERVICE, Netd, Report, Screen, held, run as ping,
        unresolved,
    };

    /// Standard output, each line at once, and standard error.
    struct Terminal(Out);

    impl Screen for Terminal {
        fn line(&mut self, text: &str) {
            self.0.line(text.as_bytes());
            self.0.flush();
        }

        fn complain(&mut self, text: &str) {
            eprintln!("{text}");
        }
    }

    /// Does what `asked` says.
    pub fn run(asked: &Asked) -> ExitCode {
        let mut client = match Netd::new().and_then(|netd| Client::open(netd, asked.size)) {
            Ok(client) => client,
            Err(why) => return failed(&why, EXIT_NO_SERVICE),
        };
        let to = match &asked.target {
            Target::Addr(addr) => {
                client.aim_at(*addr);
                *addr
            }
            Target::Name(name) => match client.aim_at_name(name) {
                Ok(addr) => addr,
                Err(e) => return failed(&unresolved(name, &e), EXIT_NO_HOST),
            },
        };
        let report = Arc::new(Mutex::new(Report::new(asked, Terminal(Out::new("ping")))));
        let interrupted = Arc::clone(&report);
        // Without a starter to hear from, Ctrl+C kills `ping` as it does most tools.
        let _ = on_interrupt(move || end(&interrupted));
        ping(asked, to, &mut client, &report);
        end(&report)
    }

    /// Shows the statistics and exits, holding the report to the last: whichever of the run
    /// and Ctrl+C comes second prints nothing more.
    fn end(report: &Mutex<Report<Terminal>>) -> ! {
        let mut report = held(report);
        let code = report.finish();
        std::process::exit(code)
    }

    fn failed(why: &str, code: u8) -> ExitCode {
        eprintln!("{why}");
        ExitCode::from(code)
    }
}
