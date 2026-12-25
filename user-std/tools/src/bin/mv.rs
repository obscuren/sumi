//! `mv SOURCE DEST`, `mv SOURCE... FOLDER`: moves each SOURCE to DEST, or into the folder under
//! its own name. To another volume, where a rename cannot go, it copies and then removes the
//! source, but only if all of the copy is safe on its disk ([`tools::moving`]).

use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;

use tools::moving::to_another_volume;
use tools::{Tool, each_target, specs};

fn main() -> ExitCode {
    let args = specs::MV.args();
    let Some((dest, sources)) = args.operands.split_last().filter(|(_, s)| !s.is_empty()) else {
        specs::MV.usage_error("missing DEST");
    };
    let mut tool = Tool::new("mv");
    each_target(
        &mut tool,
        sources,
        Path::new(dest),
        &mut |tool, source, to| match std::fs::rename(source, to) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::CrossesDevices => {
                for (at, what) in to_another_volume(source, to) {
                    tool.say(at, &what);
                }
            }
            Err(e) => tool.fail(source, &e),
        },
    );
    tool.status()
}
