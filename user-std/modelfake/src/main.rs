//! `modelfake`: the program of [`modelfake`], started by the login image's second stage
//! (`user/testconf/login-system.conf`). A thread for each connection, so an answer that has no
//! end holds up no other.
//!
//! It logs `modelfake: ready` once it listens, then a line for each connection. It serves until
//! stopped, so it never exits 0: a failure is `modelfake: FAIL <what>: <why>` and exit 1.

use std::net::{Ipv4Addr, TcpListener};
use std::process::ExitCode;
use std::thread;

fn main() -> ExitCode {
    let Err(why) = run();
    println!("modelfake: FAIL {why}");
    ExitCode::FAILURE
}

fn run() -> Result<std::convert::Infallible, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, modelfake::PORT))
        .map_err(|e| format!("bind {}: {e}", modelfake::PORT))?;
    println!("modelfake: ready");
    loop {
        let (client, _) = listener.accept().map_err(|e| format!("accept: {e}"))?;
        thread::Builder::new()
            .spawn(move || println!("modelfake: {}", modelfake::serve(client)))
            .map_err(|e| format!("a thread: {e}"))?;
    }
}
