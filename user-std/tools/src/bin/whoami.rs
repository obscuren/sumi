//! `whoami`: the name of the user this process runs as, from `/svc/accounts` (`ME`).

use std::process::ExitCode;

use tools::platform::Names;
use tools::{Out, Tool, no_operands, specs};

fn main() -> ExitCode {
    let args = specs::WHOAMI.args();
    no_operands(&specs::WHOAMI, &args);
    let mut tool = Tool::new("whoami");
    let Some(me) = Names::new().me() else {
        tool.say("/svc/accounts", "no answer");
        return tool.status();
    };
    let mut out = Out::new("whoami");
    out.line(me.name.as_bytes());
    out.flush();
    tool.status()
}
