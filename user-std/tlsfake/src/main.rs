//! `tlsfake`: the program of [`tlsfake`], started by the login image's second stage
//! (`user/testconf/login-system.conf`). A thread for each of [`tlsfake::SITES`], and one
//! connection at a time on each.
//!
//! It logs `tlsfake: ready` once every port listens, then a line for each connection. It serves
//! until stopped, so it never exits 0: a failure is `tlsfake: FAIL <what>: <why>` and exit 1.

use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;

use tlsfake::{SITES, Server};

fn main() -> ExitCode {
    let Err(why) = run();
    println!("tlsfake: FAIL {why}");
    ExitCode::FAILURE
}

fn run() -> Result<std::convert::Infallible, String> {
    let mut sites = Vec::new();
    for site in &SITES {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, site.port))
            .map_err(|e| format!("bind {}: {e}", site.port))?;
        sites.push((Server::new(site), listener));
    }
    println!("tlsfake: ready");
    let (failed, failure) = mpsc::channel();
    for (server, listener) in sites {
        let failed = failed.clone();
        thread::spawn(move || {
            let why = accept(&server, &listener);
            let _ = failed.send(format!("accept: {why}"));
        });
    }
    Err(failure.recv().expect("`failed` is held here"))
}

/// Serves until no connection can be taken: why.
fn accept(server: &Server, listener: &TcpListener) -> io::Error {
    loop {
        match listener.accept() {
            Ok((client, _)) => println!("tlsfake: {}", server.serve(client)),
            Err(e) => return e,
        }
    }
}
