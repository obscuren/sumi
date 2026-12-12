//! `touch [-d @SECONDS] FILE...`: makes each FILE that is not there, empty, and sets an
//! existing one's time to now, or with `-d` to that many seconds since 1970 (only a file's
//! owner may give a time; now is a writer's too: Linux's rule, decided by the file's server).
//! No other form of date is read.

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, UNIX_EPOCH};

use tools::{Tool, platform, specs};

fn main() -> ExitCode {
    let args = specs::TOUCH.args();
    if args.operands.is_empty() {
        specs::TOUCH.usage_error("missing FILE");
    }
    let when = args.value("d").map(|d| {
        let seconds = d.strip_prefix('@').and_then(|s| s.parse::<u64>().ok());
        let Some(seconds) = seconds else {
            specs::TOUCH.usage_error(&format!("not a date: {d} (only @SECONDS is read)"));
        };
        // A time past what the clock type holds is refused, not a panic.
        UNIX_EPOCH
            .checked_add(Duration::from_secs(seconds))
            .unwrap_or_else(|| {
                eprintln!("touch: {d}: date out of range");
                std::process::exit(1);
            })
    });
    let mut tool = Tool::new("touch");
    for operand in &args.operands {
        let path = Path::new(operand);
        let done = match std::fs::metadata(path) {
            Ok(_) => platform::touch_time(path, when),
            Err(e) if e.kind() == ErrorKind::NotFound => OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
                .map(drop)
                .and_then(|()| when.map_or(Ok(()), |_| platform::touch_time(path, when))),
            Err(e) => Err(e),
        };
        if let Err(e) = done {
            tool.fail(operand, &e);
        }
    }
    tool.status()
}
