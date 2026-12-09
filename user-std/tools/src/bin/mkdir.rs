//! `mkdir [-p] [-m MODE] DIR...`: makes each folder, of MODE (octal; else the server's, `0o755`
//! on Sumi). With `-p` it makes missing parents too, and a folder that is there already is no
//! error.

use std::fs::DirBuilder;
use std::path::Path;
use std::process::ExitCode;

use tools::{Tool, platform, specs};

fn main() -> ExitCode {
    let args = specs::MKDIR.args();
    if args.operands.is_empty() {
        specs::MKDIR.usage_error("missing DIR");
    }
    let mode = args.value("m").map(|m| match u32::from_str_radix(m, 8) {
        Ok(mode) if mode <= 0o7777 => mode,
        _ => specs::MKDIR.usage_error(&format!("invalid mode: {m}")),
    });
    let parents = args.has("p");
    let mut tool = Tool::new("mkdir");
    for dir in &args.operands {
        let path = Path::new(dir);
        if parents {
            if path.is_dir() {
                continue;
            }
            // Only a parent that is missing: `create_dir_all` takes only `AlreadyExists` for
            // "it is there", and on Sumi making a name that is a mount (`/tmp`) or one of
            // `nsd`'s folders is `Unsupported` (plan 7e Task 4).
            if let Some(parent) = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty() && !p.is_dir())
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                tool.fail(parent, &e);
                continue;
            }
        }
        let mut builder = DirBuilder::new();
        if let Some(mode) = mode {
            platform::set_dir_mode(&mut builder, mode);
        }
        if let Err(e) = builder.create(path) {
            tool.fail(dir, &e);
        }
    }
    tool.status()
}
