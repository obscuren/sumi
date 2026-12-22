//! `fetch`: saves what an `http://` URL gives (phase 11 spec §5.6; milestone 4 Task 11). A
//! documented subset of FreeBSD's.
//!
//! `fetch URL` saves the page or file under its own name, or as `fetch.out`; `-o` says where
//! instead. The connection is `netd`'s, on `/svc/net`; a name's address comes from `dnsd`.
//! Ctrl+C removes the unfinished file: `fetch` handles interrupts
//! (`std::os::sumi::interrupt`), so its pipeline is not killed; a second Ctrl+C kills it.
//!
//! What it reads, says and saves is [`tools::fetch`], over [`tools::http`]; here are its
//! sockets. Exit codes: 0 the whole page was saved; 1 it was not, also after Ctrl+C; 2 a bad
//! command line; 3 on the Mac, which has no `netd`, always.

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

use std::process::ExitCode;

use tools::fetch::parse;
use tools::specs::FETCH;

fn main() -> ExitCode {
    match parse(&FETCH.args()) {
        Ok(options) => sumi::run(&options),
        Err(why) => FETCH.usage_error(&why),
    }
}

/// The Mac has no `netd` to ask.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &tools::fetch::Options) -> std::process::ExitCode {
        tools::only_on_sumi("fetch")
    }
}

/// The network, through `netd` and `dnsd`.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::io::{self, Read, Write, stderr, stdout};
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::os::sumi::interrupt::on_interrupt;
    use std::path::Path;
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::time::Duration;

    use sumi_net::{Sys, TcpStream};
    use tools::fetch::{Network, Options, Unfinished};
    use tools::sockets::{Sockets, error, until};

    /// Does what `options` says.
    pub fn run(options: &Options) -> ExitCode {
        let Some(sockets) = Sockets::open() else {
            eprintln!("fetch: no namespace");
            return ExitCode::from(1);
        };
        let unfinished = Arc::new(Unfinished::default());
        let interrupted = Arc::clone(&unfinished);
        // Without a starter to hear from, Ctrl+C kills `fetch` as it does most tools.
        let _ = on_interrupt(move || {
            interrupted.interrupt(&mut stderr(), || std::process::exit(1));
        });
        ExitCode::from(tools::fetch::run(
            options,
            &mut Web(sockets),
            Path::new(""),
            &mut stdout(),
            &mut stderr(),
            &unfinished,
        ))
    }

    /// What makes `fetch`'s connections.
    struct Web(Sockets);

    impl Network for Web {
        type Stream = Limited;

        fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>> {
            self.0.resolve(name)
        }

        fn connect(&mut self, to: SocketAddrV4, limit: Duration) -> io::Result<Limited> {
            let stream = self.0.connect(to, Some(limit))?;
            Ok(Limited { stream, limit })
        }
    }

    /// A connection where each wait has a limit.
    struct Limited {
        stream: TcpStream<Sys>,
        limit: Duration,
    }

    impl Read for Limited {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.stream
                .read(buf, until(Some(self.limit)))
                .map_err(error)
        }
    }

    impl Write for Limited {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.stream
                .write(bytes, until(Some(self.limit)))
                .map_err(error)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}
