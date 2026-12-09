//! `clear`: clears the terminal and its scrollback (`ESC [ H`, `ESC [ 2 J`, `ESC [ 3 J`).

use std::process::ExitCode;

use tools::{Out, no_operands, specs};

fn main() -> ExitCode {
    let args = specs::CLEAR.args();
    no_operands(&specs::CLEAR, &args);
    let mut out = Out::new("clear");
    out.put(b"\x1b[H\x1b[2J\x1b[3J");
    out.flush();
    ExitCode::SUCCESS
}
