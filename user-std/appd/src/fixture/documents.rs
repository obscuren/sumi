//! The isolated UID-zero issuer owns this disposable Kura directory.
//! Only the three approved read handles cross into the bundled client.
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
    // Replace the name after approval. The client must still read the
    // selected object, and the replacement remains private to this fixture.
    let moved = format!("{path}/Moved.txt");
    fs::rename(&second, &moved).map_err(err)?;
    fs::write(&second, b"unapproved replacement").map_err(err)?;
    let pick_extra = |name: &str, bytes: &[u8]| {
        fs::write(format!("{path}/{name}"), bytes).map_err(err)?;
        select(view, raw(&folder()?), "org.sumi.notes", ["First.txt", name])
            .map_err(err)?
            .ok_or("missing other selection".to_owned())
    };
    let other = pick_extra("Third.txt", b"third file")?;
    let running = pick_extra("Fourth.txt", b"fourth file")?;
    issuer_test(
        log,
        view,
        root,
        parent,
        "Notes.app",
        false,
        Some([
            (document, "Second.txt"),
            (other, "Third.txt"),
            (running, "Fourth.txt"),
        ]),
    )?;
    for name in ["Third.txt", "Fourth.txt"] {
        fs::remove_file(format!("{path}/{name}")).map_err(err)?;
    }
    let _ = debug_write(log, "third document and reopen handled by same instance");
    require(fs::read(&second).map_err(err)? == b"unapproved replacement")?;
    fs::remove_file(&second).map_err(err)?;
    fs::rename(&moved, &second).map_err(err)?;
    let _ = debug_write(log, "selected object survived name replacement");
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
    let (document, name) = appd::picker::browse(view, raw(&folder()?), "org.sumi.notes")
        .map_err(err)?
        .ok_or("cancelled browser")?;
    require(name == "Second.txt")?;
    require(
        sumi_rt::file::read_all(raw(&document), 128, deadline_after(STARTUP)).map_err(err)?
            == b"only the second file",
    )?;
    drop(document);
    let _ = debug_write(log, "second page selected without sibling access");
    use sumi_proto::dir::publish::{CHUNK, LIMIT, Part};
    let prior = vec![0x31; LIMIT];
    fs::write(&target, &prior).map_err(err)?;
    {
        let abandoned = folder()?;
        let mut b = vec![0; sumi_abi::MSG_MAX_BYTES];
        let n = Part {
            token: 1,
            offset: 0,
            total: LIMIT as u32,
            data: &prior[..CHUNK],
        }
        .encode(&mut b)
        .map_err(err)?;
        let mut reply = [0; 16];
        sumi_rt::call(
            raw(&abandoned),
            &mut b[..n],
            &[],
            &mut reply,
            &mut [],
            deadline_after(STARTUP),
        )
        .map_err(err)?;
        require(sumi_proto::Header::decode(&reply).map_err(err)?.status == sumi_proto::OK)?;
    }
    require(fs::read(&target).map_err(err)? == prior)?;
    let mut tx = SaveAs::begin(view, folder()?, "org.sumi.notes", "Saved.txt", LIMIT)
        .map_err(err)?
        .ok_or("missing large save")?;
    let replacement: Vec<_> = (0..LIMIT).map(|i| (i % 251) as u8).collect();
    for chunk in replacement.chunks(8191) {
        tx.write(chunk).map_err(err)?;
    }
    tx.commit().map_err(|why| format!("staged save {why:?}"))?;
    require(fs::read(&target).map_err(err)? == replacement)?;
    let _ = debug_write(log, "abandoned transfer and 96 KiB replacement passed");
    for f in [first, second, target] {
        fs::remove_file(f).map_err(err)?;
    }
    fs::remove_dir(path).map_err(err)?;
    let _ = debug_write(log, "confirmed replacement passed");
    Ok(())
}
