//! The child `std-rules` starts with `std::process::Command` (plan 7b Task 6, ruling G14). Its
//! first argument picks what it does:
//!
//! - a number `N`: reads `fd:0` to the end, then writes to `fd:1` its arguments (`args [...]`),
//!   the names of the handles it was started with (`handles [...]`, sorted), whether its own
//!   namespace connection opens `/boot/bin/std-child` (`ns works`, or `ns: <error>`), its
//!   environment (one `K=V` line each, sorted) and the count of bytes it read
//!   (`stdin <count>`), and exits with `N`. Reading first means its first write comes after its
//!   parent has finished writing (`stdout_reader_gone`: that write meets a closed reader).
//! - `sleep`: sleeps 60 s, then exits 2 (its parent kills it long before).
//! - `interrupt`: asks for interrupts (`std::os::sumi::interrupt::on_interrupt`); on the first
//!   `Interrupt` it logs `interrupted` (through the `debug_log` its parent passed) and exits 0;
//!   with none in 10 s it exits 3.
//!
//! Anything else, or no argument, exits 4.

#![feature(sumi_ext)]

use std::io::{Read, Write};
use std::os::sumi::interrupt::on_interrupt;
use std::process::exit;
use std::thread;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("sleep") => {
            thread::sleep(Duration::from_secs(60));
            exit(2)
        }
        Some("interrupt") => interrupt(),
        Some(n) => match n.parse::<i32>() {
            Ok(code) => echo(&args, code),
            Err(_) => exit(4),
        },
        None => exit(4),
    }
}

/// The plan's behaviour: read `fd:0` to the end, then echo, then exit with `code`.
fn echo(args: &[String], code: i32) -> ! {
    let mut input = Vec::new();
    let read = match std::io::stdin().read_to_end(&mut input) {
        Ok(n) => n,
        Err(_) => exit(5),
    };
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    vars.sort();
    let mut out = format!("args {args:?}\n");
    let mut names = std::os::sumi::startup::names();
    names.sort();
    out.push_str(&format!("handles {names:?}\n"));
    match std::fs::metadata("/boot/bin/std-child") {
        Ok(_) => out.push_str("ns works\n"),
        Err(e) => out.push_str(&format!("ns: {e}\n")),
    }
    for (k, v) in vars {
        out.push_str(&format!("{k}={v}\n"));
    }
    out.push_str(&format!("stdin {read}\n"));
    // A reader that is gone ends the process here with 141 (`std`'s rule for `fd:1`).
    let mut stdout = std::io::stdout();
    if stdout.write_all(out.as_bytes()).is_err() || stdout.flush().is_err() {
        exit(6)
    }
    exit(code)
}

/// Waits for an `Interrupt` on `ctl`.
fn interrupt() -> ! {
    let handled = on_interrupt(|| {
        let _ = std::os::sumi::log::write(sumi_sys::LOG_INFO, "interrupted");
        exit(0)
    });
    if handled.is_err() {
        exit(5)
    }
    thread::sleep(Duration::from_secs(10));
    exit(3)
}
