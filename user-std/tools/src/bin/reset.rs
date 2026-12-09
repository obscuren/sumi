//! `reset`: resets the terminal (`ESC c`: modes, colours, screen) and, on Sumi, puts its job
//! connection back to cooked modes (lines, with echo), as after a program that left it raw.

use std::process::ExitCode;

use tools::{Out, Tool, no_operands, platform, specs};

fn main() -> ExitCode {
    let args = specs::RESET.args();
    no_operands(&specs::RESET, &args);
    let mut tool = Tool::new("reset");
    let mut out = Out::new("reset");
    out.put(b"\x1bc");
    out.flush();
    if let Err(e) = platform::reset_modes() {
        tool.fail("tty", &e);
    }
    tool.status()
}
