//! `cp [-r] SOURCE DEST`, `cp [-r] SOURCE... FOLDER`: copies each SOURCE to DEST, or into the
//! folder under its own name; a folder only with `-r`, with everything in it. A folder is never
//! copied into itself, nor a file onto itself.

use std::path::Path;
use std::process::ExitCode;

use tools::{Tool, copy_tree, each_target, inside, is_a_directory, specs};

fn main() -> ExitCode {
    let args = specs::CP.args();
    let Some((dest, sources)) = args.operands.split_last().filter(|(_, s)| !s.is_empty()) else {
        specs::CP.usage_error("missing DEST");
    };
    let mut tool = Tool::new("cp");
    each_target(
        &mut tool,
        sources,
        Path::new(dest),
        &mut |tool, source, to| {
            let meta = match std::fs::metadata(source) {
                Ok(m) => m,
                Err(e) => return tool.fail(source, &e),
            };
            if meta.is_dir() {
                if !args.has("r") {
                    return tool.fail(source, &is_a_directory());
                }
                if inside(to, source) {
                    return tool.say(source, "cannot copy a folder into itself");
                }
            } else if inside(to, source) {
                return tool.say(source, &format!("same file as {}", to.display()));
            }
            if let Err((at, e)) = copy_tree(source, to) {
                tool.fail(at, &e);
            }
        },
    );
    tool.status()
}
