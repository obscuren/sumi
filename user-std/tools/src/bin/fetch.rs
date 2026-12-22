//! `fetch`: saves what an `http://` or `https://` URL gives (phase 11 spec §5.6; milestone 4
//! Task 11; phase 12 https design §5.5). A documented subset of FreeBSD's.
//!
//! `fetch URL` saves the page or file under its own name, or as `fetch.out`; `-o` says where
//! instead. The connection is `std::net`'s, and `rustls`'s over it for `https`, where `sumi-tls`
//! says whom to trust; `--ca-cert` names a file of authorities instead of the system's.
//! Ctrl+C removes the unfinished file: `fetch` handles interrupts
//! (`std::os::sumi::interrupt`), so its pipeline is not killed; a second Ctrl+C kills it.
//!
//! What it reads, says and saves is [`tools::fetch`], over [`tools::http`]; here are its
//! sockets, and where it learns whom to trust. Exit codes: 0 the whole page was saved; 1 it was
//! not, also after Ctrl+C; 2 a bad command line; 3 on the Mac, which has no `netd`, always.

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

/// The network, and Ctrl+C.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::io::{self, stderr, stdout};
    use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
    use std::os::sumi::interrupt::on_interrupt;
    use std::path::Path;
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::time::Duration;

    use rustls::{ClientConfig, ClientConnection, StreamOwned};
    use tools::fetch::{Network, Options, Unfinished};

    /// Does what `options` says.
    pub fn run(options: &Options) -> ExitCode {
        let unfinished = Arc::new(Unfinished::default());
        let interrupted = Arc::clone(&unfinished);
        // Without a starter to hear from, Ctrl+C kills `fetch` as it does most tools.
        let _ = on_interrupt(move || {
            interrupted.interrupt(&mut stderr(), || std::process::exit(1));
        });
        ExitCode::from(tools::fetch::run(
            options,
            &mut Web { trusted: None },
            Path::new(""),
            &mut stdout(),
            &mut stderr(),
            &unfinished,
        ))
    }

    /// What makes `fetch`'s connections.
    struct Web {
        /// Whom to trust, once that is known.
        trusted: Option<Arc<ClientConfig>>,
    }

    impl Network for Web {
        type Stream = TcpStream;
        type Secure = StreamOwned<ClientConnection, TcpStream>;

        fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>> {
            tools::sockets::resolve(name)
        }

        /// A connection where each wait has the limit too.
        fn connect(&mut self, to: SocketAddrV4, limit: Duration) -> io::Result<TcpStream> {
            let stream = TcpStream::connect_timeout(&to.into(), limit)?;
            stream.set_read_timeout(Some(limit))?;
            stream.set_write_timeout(Some(limit))?;
            Ok(stream)
        }

        fn trust(&mut self, ca_cert: Option<&Path>) -> Result<(), String> {
            let config = match ca_cert {
                Some(file) => sumi_tls::client_config_with(file),
                None => sumi_tls::client_config(),
            };
            self.trusted = Some(config.map_err(|e| e.to_string())?);
            Ok(())
        }

        fn secure(&mut self, stream: TcpStream, host: &str) -> Result<Self::Secure, String> {
            let trusted = self.trusted.clone().expect("`trust` came first");
            tools::http::secure(stream, trusted, host)
        }
    }
}
