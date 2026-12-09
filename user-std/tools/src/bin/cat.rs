//! `cat [FILE]...`: writes each FILE (standard input for none or `-`) to standard output.

use std::io::Read;
use std::process::ExitCode;

use tools::{Out, Tool, inputs, specs};

fn main() -> ExitCode {
    let args = specs::CAT.args();
    let mut tool = Tool::new("cat");
    let mut out = Out::new("cat");
    let mut buf = vec![0u8; 64 * 1024];
    for operand in inputs(&args.operands) {
        let Some(mut input) = tool.open(&operand) else {
            continue;
        };
        loop {
            match input.read(&mut buf) {
                Ok(0) => break,
                // Passed on at once: the next read may wait for its writer.
                Ok(n) => {
                    out.put(&buf[..n]);
                    out.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    tool.fail(&operand, &e);
                    break;
                }
            }
        }
    }
    out.flush();
    tool.status()
}
