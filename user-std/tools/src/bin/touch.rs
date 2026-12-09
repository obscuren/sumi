//! `touch FILE...`: makes each FILE that is not there, empty. On the Mac it also sets an
//! existing one's time to now; on Sumi the file protocol cannot set times, so an existing file
//! is left as it is (ruling L17).

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;

use tools::{Tool, platform, specs};

fn main() -> ExitCode {
    let args = specs::TOUCH.args();
    if args.operands.is_empty() {
        specs::TOUCH.usage_error("missing FILE");
    }
    let mut tool = Tool::new("touch");
    for operand in &args.operands {
        let path = Path::new(operand);
        let done = match std::fs::metadata(path) {
            Ok(_) => platform::touch_time(path),
            Err(e) if e.kind() == ErrorKind::NotFound => OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
                .map(drop),
            Err(e) => Err(e),
        };
        if let Err(e) = done {
            tool.fail(operand, &e);
        }
    }
    tool.status()
}
