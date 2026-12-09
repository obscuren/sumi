//! `cp [-r] SOURCE DEST`, `cp [-r] SOURCE... FOLDER`: copies each SOURCE to DEST, or into the
//! folder under its own name; a folder only with `-r`, with everything in it. A folder is never
//! copied into itself, nor a file onto itself.

use std::path::Path;
use std::process::ExitCode;

use tools::{Tool, copy_tree, inside, is_a_directory, specs, target};

fn main() -> ExitCode {
    let args = specs::CP.args();
    let Some((dest, sources)) = args.operands.split_last().filter(|(_, s)| !s.is_empty()) else {
        specs::CP.usage_error("missing DEST");
    };
    let dest = Path::new(dest);
    let mut tool = Tool::new("cp");
    if sources.len() > 1 && !dest.is_dir() {
        tool.say(dest, "not a directory");
        return tool.status();
    }
    for source in sources {
        let source = Path::new(source);
        let meta = match std::fs::metadata(source) {
            Ok(m) => m,
            Err(e) => {
                tool.fail(source, &e);
                continue;
            }
        };
        let to = target(source, dest);
        if meta.is_dir() {
            if !args.has("r") {
                tool.fail(source, &is_a_directory());
                continue;
            }
            if inside(&to, source) {
                tool.say(source, "cannot copy a folder into itself");
                continue;
            }
        } else if inside(&to, source) {
            tool.say(source, &format!("same file as {}", to.display()));
            continue;
        }
        if let Err((at, e)) = copy_tree(source, &to) {
            tool.fail(at, &e);
        }
    }
    tool.status()
}
