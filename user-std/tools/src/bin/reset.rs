//! `reset`: resets the terminal (`ESC c`: modes, colours, screen) and, on Sumi, sets its own
//! job connection's modes to cooked (lines, with echo). `consoled` keeps modes per console
//! job and drops them when the job ends, so that last part changes nothing the shell or the
//! next program gets (each starts with its own job's modes); the `ESC c` is what resets.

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
