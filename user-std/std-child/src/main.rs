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
//! - `opens N`: starts `N` threads that, released together, each take the `metadata` of
//!   `/q<i>` through the process's `ns` (`std-rules`' own slow server in
//!   `opens_outrun_the_queue`); exits with the number that failed or were not directories
//!   (at most 100), 0 if none did, 7 if a thread could not be started.
//! - `interrupt`: asks for interrupts (`std::os::sumi::interrupt::on_interrupt`); on the first
//!   `Interrupt` it logs `interrupted` (through the `debug_log` its parent passed) and exits 0;
//!   with none in 10 s it exits 3.
//! - `terminal`: for `std-rules`' `silent_console`, which starts it marked a terminal on all
//!   three streams, with a `tty` connection nobody answers. It takes what `is_terminal` says
//!   of stdin, stdout and stderr (bits 0, 1, 2), then asks its terminal for its size, which
//!   must fail with `TimedOut` after `std`'s deadline for a console's answer (10 s; between
//!   9 and 18 s here), and exits with 10 plus the bits. No terminal: 30; an answer: 31;
//!   another error: 32; too soon or too late: 33.
//! - `a b` (phase 7.6, `std_passes_the_cmdline`; started as `std-child "a b" é`): writes
//!   `cmdline <line>`, the command line `process_info` gives for its own pid through the
//!   `job` it was given (`std` passes `cmdline_of` of the arguments, the program's name
//!   first), and exits 0; without a `job`, or with no answer, it writes why and exits 8.
//! - `session` (phase 7.6, `std_passes_session_on`): starts `std-child session-rights` twice
//!   in the `job` it was given, its output piped, first as `Command` does by default (`std`
//!   hands on a `SESSION_RIGHTS` duplicate of the `session` it was given), then with
//!   `CommandExt::session(None)`; writes `default <line>` and `none <line>`, each child's
//!   line, and exits 0.
//! - `session-rights`: writes `session <rights>` (hex), the rights of the `session` handle
//!   it was started with (each right tried alone with `handle_duplicate`), or `session none`;
//!   exits 0.
//! - `open-error` (phase 7.6, `no_memory_reads_not_enough_memory`): takes the `metadata` of
//!   `/q` through its `ns` (`std-rules`' own server, which answers `NO_MEMORY`) and writes
//!   `error <kind>: <message>` (the `io::Error` `std` made of the answer), or `opened`;
//!   exits 0.
//!
//! Anything else, or no argument, exits 4.

#![feature(sumi_ext)]

use std::io::{ErrorKind, IsTerminal, Read, Write};
use std::os::sumi::handle::AsRawHandle;
use std::os::sumi::interrupt::on_interrupt;
use std::os::sumi::process::CommandExt;
use std::os::sumi::startup;
use std::process::{Command, exit};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("sleep") => {
            thread::sleep(Duration::from_secs(60));
            exit(2)
        }
        Some("interrupt") => interrupt(),
        Some("terminal") => terminal(),
        Some("a b") => cmdline(),
        Some("session") => session(),
        Some("session-rights") => session_rights(),
        Some("open-error") => open_error(),
        Some("opens") => match args.get(2).and_then(|n| n.parse::<usize>().ok()) {
            Some(n) => opens(n),
            None => exit(4),
        },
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

/// `terminal` (see the module docs).
fn terminal() -> ! {
    let bits = i32::from(std::io::stdin().is_terminal())
        | i32::from(std::io::stdout().is_terminal()) << 1
        | i32::from(std::io::stderr().is_terminal()) << 2;
    let Some(terminal) = std::os::sumi::terminal::current() else {
        exit(30)
    };
    let start = Instant::now();
    match terminal.size() {
        Ok(_) => exit(31),
        Err(e) if e.kind() != ErrorKind::TimedOut => exit(32),
        Err(_) => {}
    }
    let waited = start.elapsed();
    if waited < Duration::from_secs(9) || waited > Duration::from_secs(18) {
        exit(33)
    }
    exit(10 + bits)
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

/// `n` threads, released together, each take one `metadata`; exits with how many failed.
fn opens(n: usize) -> ! {
    let start = Arc::new(Barrier::new(n));
    let mut threads = Vec::new();
    for i in 0..n {
        let start = Arc::clone(&start);
        let spawned = thread::Builder::new().spawn(move || {
            start.wait();
            matches!(std::fs::metadata(format!("/q{i}")), Ok(m) if m.is_dir())
        });
        match spawned {
            Ok(t) => threads.push(t),
            Err(_) => exit(7),
        }
    }
    let failed = threads
        .into_iter()
        .map(|t| t.join().unwrap_or(false))
        .filter(|ok| !ok)
        .count();
    exit(failed.min(100) as i32)
}

/// Writes `text` to stdout whole and exits with `code` (6 if it cannot be written).
fn write_out(text: &str, code: i32) -> ! {
    let mut stdout = std::io::stdout();
    if stdout.write_all(text.as_bytes()).is_err() || stdout.flush().is_err() {
        exit(6)
    }
    exit(code)
}

/// `a b`: this process's command line as `process_info` gives it.
fn cmdline() -> ! {
    let Some(job) = startup::take("job") else {
        write_out("no job\n", 8)
    };
    let pid = match sumi_sys::own_pid() {
        Ok(pid) => pid,
        Err(e) => write_out(&format!("own_pid: {e:?}\n"), 8),
    };
    match sumi_sys::process_info(sumi_sys::Handle(job.as_raw_handle()), pid) {
        Ok(info) => write_out(
            &format!("cmdline {}\n", String::from_utf8_lossy(info.cmdline())),
            0,
        ),
        Err(e) => write_out(&format!("process_info: {e:?}\n"), 8),
    }
}

/// `session`: what a child gets as `session`, by default and with `session(None)`.
fn session() -> ! {
    let mut out = String::new();
    for (how, none) in [("default", false), ("none", true)] {
        let mut cmd = Command::new("std-child");
        cmd.arg("session-rights");
        if none {
            cmd.session(None);
        }
        match cmd.output() {
            Ok(o) => out.push_str(&format!("{how} {}", String::from_utf8_lossy(&o.stdout))),
            Err(e) => out.push_str(&format!("{how} spawn: {e}\n")),
        }
    }
    write_out(&out, 0)
}

/// `session-rights`: the rights of the `session` this process was started with.
fn session_rights() -> ! {
    let line = match startup::take("session") {
        None => "session none\n".to_string(),
        Some(h) => format!("session {:#x}\n", rights_of(h.as_raw_handle())),
    };
    write_out(&line, 0)
}

/// The rights the handle `h` holds: each right a duplicate can be made with alone (the
/// kernel does not say which a handle holds).
fn rights_of(h: u64) -> u32 {
    let mut held = 0;
    // One step per defined right.
    for bit in 0..sumi_sys::rights::ALL.count_ones() {
        let right = 1u32 << bit;
        if let Ok(probe) = sumi_sys::handle_duplicate(sumi_sys::Handle(h), right) {
            let _ = sumi_sys::handle_close(probe);
            held |= right;
        }
    }
    held
}

/// `open-error`: the error `std` makes of the answer to an open of `/q`.
fn open_error() -> ! {
    let line = match std::fs::metadata("/q") {
        Ok(_) => "opened\n".to_string(),
        Err(e) => format!("error {:?}: {e}\n", e.kind()),
    };
    write_out(&line, 0)
}
