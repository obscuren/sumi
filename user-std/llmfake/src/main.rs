//! `llmfake [--keep DIR]`: the program of [`llmfake`], started by the second stage of the login image
//! (`user/testconf/login-system.conf`), and with `--keep` by that of `kokoro-check`'s disk
//! (`xtask/src/sdk/shop/kokoro.rs`). A thread for each connection, so an answer that has no end holds up
//! no other.
//!
//! It logs `llmfake: ready` once it listens, then a line for each connection. It serves until
//! stopped, so it never exits 0: a failure is `llmfake: FAIL <what>: <why>` and exit 1.

use std::net::{Ipv4Addr, TcpListener};
use std::process::ExitCode;
use std::sync::Arc;
use std::thread;

use llmfake::Keep;

fn main() -> ExitCode {
    let Err(why) = run();
    println!("llmfake: FAIL {why}");
    ExitCode::FAILURE
}

fn run() -> Result<std::convert::Infallible, String> {
    let keep = llmfake::kept_in(std::env::args().skip(1))?
        .map(|dir| Keep::new(dir).map_err(|e| format!("the folder of the questions: {e}")))
        .transpose()?
        .map(Arc::new);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, llmfake::PORT))
        .map_err(|e| format!("bind {}: {e}", llmfake::PORT))?;
    println!("llmfake: ready");
    loop {
        let (client, _) = listener.accept().map_err(|e| format!("accept: {e}"))?;
        let keep = keep.clone();
        thread::Builder::new()
            .spawn(move || println!("llmfake: {}", llmfake::serve(client, keep.as_deref())))
            .map_err(|e| format!("a thread: {e}"))?;
    }
}
