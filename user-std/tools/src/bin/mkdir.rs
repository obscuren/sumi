//! `mkdir [-p] [-m MODE] DIR...`: makes each folder, of MODE (octal; else the server's, `0o755`
//! on Sumi). With `-p` it makes missing parents too, and a folder that is there already is no
//! error.

use std::fs::DirBuilder;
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
        let mut builder = DirBuilder::new();
        // With `-p`, `std`'s own `create_dir_all`: a folder that is there already is no error.
        // On Sumi `nsd` answers `EXISTS` for its own names (`/tmp`, a mount point, ruling
        // T4-C1), so this works through them too.
        builder.recursive(parents);
        if let Some(mode) = mode {
            platform::set_dir_mode(&mut builder, mode);
        }
        if let Err(e) = builder.create(dir) {
            tool.fail(dir, &e);
        }
    }
    tool.status()
}
