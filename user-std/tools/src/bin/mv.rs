//! `mv SOURCE DEST`, `mv SOURCE... FOLDER`: moves each SOURCE to DEST, or into the folder under
//! its own name. Across file servers (or mounts on the Mac), where a rename cannot go, it copies
//! and then removes the source.

use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;

use tools::{Tool, copy_tree, remove_tree, specs, target};

fn main() -> ExitCode {
    let args = specs::MV.args();
    let Some((dest, sources)) = args.operands.split_last().filter(|(_, s)| !s.is_empty()) else {
        specs::MV.usage_error("missing DEST");
    };
    let dest = Path::new(dest);
    let mut tool = Tool::new("mv");
    if sources.len() > 1 && !dest.is_dir() {
        tool.say(dest, "not a directory");
        return tool.status();
    }
    for source in sources {
        let source = Path::new(source);
        let to = target(source, dest);
        match std::fs::rename(source, &to) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::CrossesDevices => {
                if let Err((at, e)) = copy_tree(source, &to).and_then(|()| remove_tree(source)) {
                    tool.fail(at, &e);
                }
            }
            Err(e) => tool.fail(source, &e),
        }
    }
    tool.status()
}
