//! The isolated UID-zero issuer owns this disposable Kura directory.
//! Only one read handle crosses into the bundled client.
use super::*;
use appd::picker::{Failure, SaveAs, select};
pub(super) fn exercise(
    log: Handle,
    view: Handle,
    root: Handle,
    parent: Handle,
) -> Result<(), String> {
    let path = format!("{}/picker-{}", appd::policy::store::DIRECTORY, clock_get());
    fs::create_dir(&path).map_err(err)?;
    let folder = || -> Result<_, String> {
        Ok(own(ns::open(
            view,
            &path,
            sumi_proto::dir::DIRECTORY,
            deadline_after(STARTUP),
        )
        .map_err(err)?
        .0))
    };
    let first = format!("{path}/First.txt");
    let second = format!("{path}/Second.txt");
    let target = format!("{path}/Saved.txt");
    fs::write(&first, b"private sibling").map_err(err)?;
    fs::write(&second, b"only the second file").map_err(err)?;
    let pick = || {
        select(
            view,
            raw(&folder()?),
            "org.sumi.notes",
            ["First.txt", "Second.txt"],
        )
        .map_err(err)
    };
    require(pick()?.is_none())?;
    let _ = debug_write(log, "picker cancellation passed");
    let document = pick()?.ok_or("missing selection")?;
    issuer_test(log, view, root, parent, "Notes.app", false, Some(document))?;
    let _ = debug_write(log, "selected file delivered without its parent");
    let begin = || SaveAs::begin(view, folder()?, "org.sumi.notes", "Saved.txt", 5).map_err(err);
    let save = || begin()?.ok_or("missing save confirmation".to_owned());
    let mut tx = save()?;
    tx.write(b"par").map_err(err)?;
    require(tx.commit() == Err(Failure::Incomplete) && !fs::exists(&target).map_err(err)?)?;
    let _ = debug_write(log, "incomplete save unpublished");
    let mut tx = save()?;
    tx.write(b"draft").map_err(err)?;
    tx.commit().map_err(|why| format!("creation {why:?}"))?;
    require(fs::read(&target).map_err(err)? == b"draft")?;
    let _ = debug_write(log, "new document published");
    require(begin()?.is_none() && fs::read(&target).map_err(err)? == b"draft")?;
    let _ = debug_write(log, "replacement cancelled");
    let mut tx = save()?;
    tx.write(b"again").map_err(err)?;
    fs::write(&target, b"other").map_err(err)?;
    require(tx.commit() == Err(Failure::Changed) && fs::read(&target).map_err(err)? == b"other")?;
    let _ = debug_write(log, "replacement conflict preserved other writer");
    let mut tx = save()?;
    tx.write(b"fi").map_err(err)?;
    tx.write(b"nal").map_err(err)?;
    tx.commit().map_err(|why| format!("publish {why:?}"))?;
    require(fs::read(&target).map_err(err)? == b"final")?;
    for f in [first, second, target] {
        fs::remove_file(f).map_err(err)?;
    }
    fs::remove_dir(path).map_err(err)?;
    let _ = debug_write(log, "confirmed replacement passed");
    Ok(())
}
