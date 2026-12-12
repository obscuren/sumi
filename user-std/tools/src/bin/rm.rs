//! `rm [-r] [-f] FILE...`: removes each FILE; a folder only with `-r`, with everything in it.
//! `-f`: a FILE that is not there is no error, and no FILE at all is none either. `/`, and a
//! path whose last name is `.` or `..` (however many `/`s end it), are never removed
//! ([`tools::removal_refused`]).
//!
//! `-r` goes on past a failure (an unreadable subfolder, a file it may not remove): it reports
//! each one as `rm: PATH: why`, removes the rest, and exits 1.
//!
//! On Sumi, `std`'s removal opens the file to see what it is (7d T3-M1), so a file its user
//! cannot read cannot be removed (`permission denied`), even from a folder they may change.

use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;

use tools::{Tool, is_a_directory, removal_refused, remove_tree_reporting, specs};

fn main() -> ExitCode {
    let args = specs::RM.args();
    let (recursive, force) = (args.has("r"), args.has("f"));
    if args.operands.is_empty() && !force {
        specs::RM.usage_error("missing FILE");
    }
    let mut tool = Tool::new("rm");
    for operand in &args.operands {
        let path = Path::new(operand);
        if let Some(why) = removal_refused(operand) {
            tool.say(operand, why);
            continue;
        }
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound && force => continue,
            Err(e) => {
                tool.fail(operand, &e);
                continue;
            }
        };
        if !meta.is_dir() {
            if let Err(e) = std::fs::remove_file(path) {
                tool.fail(path, &e);
            }
        } else if recursive {
            // Goes on past a failure: each one is reported, the rest removed, the status 1.
            remove_tree_reporting(path, &mut |at, e| tool.fail(at, e));
        } else {
            tool.fail(path, &is_a_directory());
        }
    }
    tool.status()
}
