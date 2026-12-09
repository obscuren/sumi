//! `rm [-r] [-f] FILE...`: removes each FILE; a folder only with `-r`, with everything in it.
//! `-f`: a FILE that is not there is no error, and no FILE at all is none either. `.` and `..`
//! are never removed.
//!
//! On Sumi, `std`'s removal opens the file to see what it is (7d T3-M1), so a file its user
//! cannot read cannot be removed (`permission denied`), even from a folder they may change.

use std::io::ErrorKind;
use std::path::{Component, Path};
use std::process::ExitCode;

use tools::{Tool, is_a_directory, remove_tree, specs};

fn main() -> ExitCode {
    let args = specs::RM.args();
    let (recursive, force) = (args.has("r"), args.has("f"));
    if args.operands.is_empty() && !force {
        specs::RM.usage_error("missing FILE");
    }
    let mut tool = Tool::new("rm");
    for operand in &args.operands {
        let path = Path::new(operand);
        let last = path.components().next_back();
        if matches!(last, Some(Component::CurDir | Component::ParentDir)) || operand.ends_with("/.")
        {
            tool.say(operand, "refusing to remove . or ..");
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
        let removed = if !meta.is_dir() {
            std::fs::remove_file(path).map_err(|e| (path.to_path_buf(), e))
        } else if recursive {
            remove_tree(path)
        } else {
            Err((path.to_path_buf(), is_a_directory()))
        };
        if let Err((at, e)) = removed {
            tool.fail(at, &e);
        }
    }
    tool.status()
}
