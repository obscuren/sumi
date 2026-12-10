//! The fude-term boot's terminal checks (phase 7.5b Task 6; spec §5.1, §5.4, §6; invariant
//! P7). `ttytest <case> <file> [<file>]` appends its answer to `<file>` as one line, which
//! `checker` logs:
//!
//! - `streams`: `streams <fd0><fd1><fd2> <cols>x<rows>`, each digit 1 if that stream is a
//!   terminal (`IsTerminal`), and the console's size (`0x0` with no terminal).
//! - `modes`: `modes canonical=<0|1> echo=<0|1>`, the job's modes.
//! - `noecho-crash`: turns echo off through `std` (the job's other modes kept), answers
//!   `noecho`, then faults: the console must put echo back when the dying process's handles
//!   close (spec §5.4, R7).
//! - `raw-crash`: the same in raw mode (answers `raw`).
//! - `noecho-restore`: turns echo off, then on again itself, and answers `restored`: the
//!   console has nothing to restore when it ends (no second `echo on` line).
//! - `busy`: takes connections to its job (`connect_again`) until the console refuses one,
//!   answers `busy refused after <n>`, then starts `ttytest streams <file>` with its own
//!   streams: the child must start, with no stream a terminal (`streams 000 0x0`).
//! - `orphan`: starts `ttytest hold /tmp/hold.tick` with its own streams (a connection to the
//!   job comes with them), waits until its counter reached 1 (so it ran), and ends without
//!   waiting for it, answering `orphan`.
//! - `hold`: writes a counter to `<file>` (not a `.out` file: overwritten, five times a second)
//!   until killed.
//! - `stopped <tick> <file>`: whether the counter in `<tick>` stood still for a second:
//!   `stopped at <n>` or `running` (the `hold` an `orphan` left must be gone once its line
//!   ended; `<n>`, its last count, shows it had run: no number if it never did).
//! - `spin`: waits to be killed (no file); `spin <file>` answers `spinning` first.
//! - `kill-fude <file> <tick>` (Task 7, Fude inside Fude): starts `/boot/bin/fude` with its
//!   own streams (a shell on this program's line, which opens a sub-session there), answers
//!   `started`, waits until the counter in `<tick>` reached 1 (a `ttytest hold <tick>` typed
//!   into a shell inside that shell is running), kills the shell it started (that process
//!   alone), waits for the counter to stand still and answers `killed, stopped at <n>`: the
//!   console must end that shell's sub-session and the one inside it, and the shell inside
//!   must hear that hang-up and kill its program, all while this program still runs (after
//!   its line ends its shell kills the line's job, everything started here with it). A
//!   counter that still counts 10 s after the kill fails the case.
//!
//! Exit codes: 0 answered, 1 a request failed (the reason on stderr), 2 bad arguments.

#![feature(sumi_ext)]

use std::fs::OpenOptions;
use std::io::{IsTerminal, Write};
use std::os::sumi::process::CommandExt;
use std::os::sumi::terminal::{self, Modes};
use std::process::{Command, ExitCode};
use std::time::Duration;

const SELF: &str = "/boot/bin/ttytest";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let arg = |i: usize| args.get(i).map(String::as_str);
    let result = match (arg(1), arg(2), arg(3)) {
        (Some("spin"), None, None) => spin(),
        (Some("hold"), Some(file), None) => hold(file),
        (Some("stopped"), Some(tick), Some(file)) => stopped(tick, file),
        (Some("kill-fude"), Some(file), Some(tick)) => kill_fude(file, tick),
        (Some(case), Some(file), None) => match case {
            "streams" => answer(file, &streams()),
            "modes" => modes().and_then(|m| answer(file, &m)),
            "noecho-crash" => crash(file, |m| Modes { echo: false, ..m }, "noecho"),
            "raw-crash" => crash(file, |_| Modes::RAW, "raw"),
            "noecho-restore" => restore(file),
            "busy" => busy(file),
            "orphan" => orphan(file),
            "spin" => answer(file, "spinning").and_then(|()| spin()),
            _ => return usage(),
        },
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ttytest: {e}");
            ExitCode::from(1)
        }
    }
}

fn usage() -> ExitCode {
    eprintln!(
        "usage: ttytest streams|modes|noecho-crash|raw-crash|noecho-restore|busy|orphan|spin <file>\n       ttytest hold <tick> | stopped <tick> <file> | kill-fude <file> <tick> | spin"
    );
    ExitCode::from(2)
}

/// Appends `line` to `file`.
fn answer(file: &str, line: &str) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .map_err(|e| format!("{file}: {e}"))?;
    writeln!(f, "{line}").map_err(|e| format!("{file}: {e}"))
}

fn terminal() -> Result<&'static terminal::Terminal, String> {
    terminal::current().ok_or_else(|| "no terminal".to_string())
}

fn streams() -> String {
    let bit = |t: bool| if t { '1' } else { '0' };
    let size = terminal::current()
        .and_then(|t| t.size().ok())
        .map_or((0, 0), |s| (s.cols, s.rows));
    format!(
        "streams {}{}{} {}x{}",
        bit(std::io::stdin().is_terminal()),
        bit(std::io::stdout().is_terminal()),
        bit(std::io::stderr().is_terminal()),
        size.0,
        size.1
    )
}

fn modes() -> Result<String, String> {
    let m = terminal()?.modes().map_err(|e| format!("modes: {e}"))?;
    Ok(format!(
        "modes canonical={} echo={}",
        u8::from(m.canonical),
        u8::from(m.echo)
    ))
}

/// Sets the modes `change` makes of the job's, answers `said`, then faults.
fn crash(file: &str, change: impl FnOnce(Modes) -> Modes, said: &str) -> Result<(), String> {
    let t = terminal()?;
    let now = t.modes().map_err(|e| format!("modes: {e}"))?;
    t.set_modes(change(now))
        .map_err(|e| format!("set modes: {e}"))?;
    answer(file, said)?;
    // A write to an address nothing maps: the kernel kills the process (#PF).
    // SAFETY: none: the fault is the point, and nothing runs after it.
    unsafe { std::ptr::without_provenance_mut::<u8>(0x10).write_volatile(1) };
    Err("still running after the fault".into())
}

fn restore(file: &str) -> Result<(), String> {
    let t = terminal()?;
    let found = t.modes().map_err(|e| format!("modes: {e}"))?;
    t.set_modes(Modes {
        echo: false,
        ..found
    })
    .map_err(|e| format!("set modes: {e}"))?;
    t.set_modes(found)
        .map_err(|e| format!("set modes back: {e}"))?;
    answer(file, "restored")
}

fn busy(file: &str) -> Result<(), String> {
    let t = terminal()?;
    let mut held = Vec::new();
    // The console's limit is 16 a job: a few past it is plenty.
    let refused = loop {
        if held.len() > 64 {
            return Err("no refusal after 64 connections".into());
        }
        match t.connect_again() {
            Ok(conn) => held.push(conn),
            Err(e) => break e,
        }
    };
    answer(
        file,
        &format!("busy refused after {} ({:?})", held.len(), refused.kind()),
    )?;
    let status = Command::new(SELF)
        .args(["streams", file])
        .status()
        .map_err(|e| format!("child: {e}"))?;
    drop(held);
    if status.success() {
        Ok(())
    } else {
        Err(format!("child: {status}"))
    }
}

fn orphan(file: &str) -> Result<(), String> {
    const TICK: &str = "/tmp/hold.tick";
    let _ = std::fs::remove_file(TICK);
    let child = Command::new(SELF)
        .args(["hold", TICK])
        .spawn()
        .map_err(|e| format!("child: {e}"))?;
    // The positive control (review of Task 6, m-2): the child has run before this answers.
    if !counted(TICK, 100) {
        return Err("the child never counted to 1".into());
    }
    // Not waited for: dropping the `Child` closes this side's handles; the child runs on.
    drop(child);
    answer(file, "orphan")
}

/// Whether the counter in `tick` reached 1 within `tries` looks, 50 ms apart.
fn counted(tick: &str, tries: u32) -> bool {
    (0..tries).any(|_| {
        let n = std::fs::read_to_string(tick).ok();
        if n.and_then(|n| n.trim().parse::<u64>().ok())
            .is_some_and(|n| n >= 1)
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
        false
    })
}

fn kill_fude(file: &str, tick: &str) -> Result<(), String> {
    let _ = std::fs::remove_file(tick);
    // A shell needs the job its line runs in, to make its pipelines' jobs there: `std` gives
    // a child its streams and a namespace, not `job`.
    let mut command = Command::new("/boot/bin/fude");
    if let Some(job) = std::os::sumi::startup::take("job") {
        command.handle("job", job);
    }
    let mut shell = command.spawn().map_err(|e| format!("fude: {e}"))?;
    answer(file, "started")?;
    // Four minutes: the boot types two lines meanwhile.
    let ran = counted(tick, 4800);
    shell.kill().map_err(|e| format!("kill: {e}"))?;
    shell.wait().map_err(|e| format!("wait: {e}"))?;
    if !ran {
        return Err("the counter never reached 1".into());
    }
    // The shell inside the killed one heard its sub-session hang up and killed what it ran:
    // the counter stands still now, while this program still runs. (Once this program's own
    // line ends, its shell kills the line's job, and with it everything started here: a
    // counter read after that shows nothing.)
    //
    // Still is the file's whole text unchanged over two windows running, each three of the
    // counter's steps (review of Task 7, n-1). The text, not the number in it: `hold` writes
    // with `std::fs::write`, which empties the file and then writes, so a kill between the
    // two leaves the file empty for good, and that is a counter that stopped too (it had
    // counted: `ran`, above). An empty file seen while the counter still runs is gone by the
    // next read.
    let read = || std::fs::read_to_string(tick).unwrap_or_default();
    let mut last = read();
    let mut still = 0;
    for _ in 0..STILL_TRIES {
        std::thread::sleep(Duration::from_millis(600));
        let now = read();
        still = if now == last { still + 1 } else { 0 };
        if still == 2 {
            let at = match now.trim() {
                "" => "an emptied file",
                n => n,
            };
            return answer(file, &format!("killed, stopped at {at}"));
        }
        last = now;
    }
    // In the file too: the boot stops at a `FAILED` line instead of waiting out its time.
    let why = "the program in the shell inside the killed shell still counts";
    let _ = answer(file, &format!("FAILED: {why}"));
    Err(why.into())
}

/// How often `kill-fude` looks for a counter that stands still: 10 s in all.
const STILL_TRIES: u32 = 16;

fn hold(tick: &str) -> Result<(), String> {
    for n in 0u64.. {
        std::fs::write(tick, n.to_string()).map_err(|e| format!("{tick}: {e}"))?;
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn stopped(tick: &str, file: &str) -> Result<(), String> {
    let read = || std::fs::read_to_string(tick).unwrap_or_default();
    let before = read();
    std::thread::sleep(Duration::from_secs(1));
    let after = read();
    if before == after {
        answer(file, &format!("stopped at {}", after.trim()))
    } else {
        answer(file, "running")
    }
}

fn spin() -> Result<(), String> {
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}
