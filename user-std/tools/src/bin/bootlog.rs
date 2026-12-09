//! `bootlog [--level warn|error] [--since SEQ] [--panic]` (consoles spec §7.5, §8.4; plan 7e
//! Task 6): prints the system log since boot as the F12 screen shows it (its rows, ruling L18:
//! time, tag, text and status word, a line each), read from `/svc/log`, which the log screen
//! serves from the records it keeps; `--level` keeps only warnings and errors, or errors;
//! `--since SEQ` starts at the record numbered SEQ. A tag is the kernel's when a `pid 0`
//! record named it, and with `--since` only the records read count: a process logging under a
//! kernel tag whose kernel records all came before SEQ shows as the kernel's (invariant H10;
//! the screen has the same limit for the records it dropped).
//! `--panic` prints the report the kernel kept from a panic in the last boot, or `no panic
//! report` (ruling L19: a report of the kept area's whole 4064 bytes was cut, and says so).
//!
//! Colour only when standard output is a terminal (which `std` on Sumi never says it is).

use std::io::IsTerminal;
use std::process::ExitCode;

use tools::bootlog::{BootLog, Level, panic_text};
use tools::{Out, Tool, no_operands, platform, specs};

fn main() -> ExitCode {
    let args = specs::BOOTLOG.args();
    no_operands(&specs::BOOTLOG, &args);
    let level = match args.value("level") {
        None => Level::All,
        Some(text) => Level::parse(text)
            .unwrap_or_else(|| specs::BOOTLOG.usage_error("--level is warn or error")),
    };
    let since = match args.value("since") {
        None => 0,
        Some(text) => text
            .parse()
            .unwrap_or_else(|_| specs::BOOTLOG.usage_error("--since needs a sequence number")),
    };
    let mut tool = Tool::new("bootlog");
    let log = match platform::Log::open() {
        Ok(log) => log,
        Err(e) => {
            tool.fail("/svc/log", &e);
            return tool.status();
        }
    };
    let mut out = Out::new("bootlog");
    if args.has("panic") {
        match log.panic_report() {
            Ok(report) => out.put(panic_text(&report).as_bytes()),
            Err(e) => tool.fail("/svc/log", &e),
        }
        out.flush();
        return tool.status();
    }
    let mut rows = BootLog::new(level, since, std::io::stdout().is_terminal());
    // Until a reply brings no newer record: the log as it is when it is read to its end.
    loop {
        let from = rows.next_seq();
        match log.read(from) {
            Ok((_, records)) => out.put(rows.rows(&records).as_bytes()),
            Err(e) => {
                tool.fail("/svc/log", &e);
                break;
            }
        }
        if rows.next_seq() <= from {
            break;
        }
    }
    out.flush();
    tool.status()
}
