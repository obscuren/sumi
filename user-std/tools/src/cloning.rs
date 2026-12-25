//! `cp`'s first way to copy a file: to a fresh name on the same volume, with its blocks shared.
//! A failed or ambiguous publication is never overwritten.
use std::{env, fs::Metadata, io, path::Path};
use sumi_proto::{BAD_MESSAGE, dir, path::join_normalised};
use sumi_rt::{deadline_after, handle_close, ns, supervise::StatusName};

/// `false`: nothing was made, and `from` has to be copied another way.
pub fn copy(from: &Path, to: &Path, meta: &Metadata) -> io::Result<bool> {
    // Overwrite and non-regular copies have different semantics.
    if !dir::cloning::ENABLED || !meta.is_file() || to.try_exists()? {
        return Ok(false);
    }
    let cwd = env::current_dir()?;
    let error = |s| io::Error::other(format!("{}", StatusName(s)));
    let resolve = |p: &Path| {
        join_normalised(
            cwd.to_str().ok_or(BAD_MESSAGE)?,
            p.to_str().ok_or(BAD_MESSAGE)?,
        )
    };
    let source = resolve(from).map_err(error)?;
    let dest = resolve(to).map_err(error)?;
    let (parent, name) = dest.rsplit_once('/').ok_or_else(|| error(BAD_MESSAGE))?;
    let view = ns::root().ok_or_else(|| io::Error::other("no namespace"))?;
    let until = || deadline_after(30_000_000_000);
    let mode = crate::platform::mode(meta) as u16;
    let (src, _) = ns::open(view, &source, 0, until()).map_err(error)?;
    let result = ns::open(view, parent, dir::DIRECTORY, until()).and_then(|(dir, _)| {
        let done = sumi_files::clone::share(src, dir, name, mode, &|| false);
        let _ = handle_close(dir);
        done
    });
    let _ = handle_close(src);
    result.map_err(error)
}
