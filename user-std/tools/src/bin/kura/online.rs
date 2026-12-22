//! The guest side of `kura status`, `check`, `scrub`, `set` and `protect`
//! (plan 6I-6): the privd approval, the caller's own /home connection and
//! file handle, and the pacing. The decisions are in `maintenance.rs` and
//! `integrity.rs`, which the host tests.
use super::{Request, integrity, maintenance, system};
use maintenance::{Failure, Route};
use sumi_proto::{
    BAD_MESSAGE, OK, Status, UNAVAILABLE, dir, from_error,
    header::Header,
    kura::{MAX, Op, Page, Row, VersionPage},
};
use sumi_rt::{Handle, call, deadline_after, handle_close, ns, privilege, random_get};

/// Between polls of a running check.
const POLL_PACE: std::time::Duration = std::time::Duration::from_millis(5);
/// Before asking again for a request the server would not prepare.
pub(super) const PREPARE_PACE: std::time::Duration = std::time::Duration::from_millis(250);

/// privd fails a request before its box (the server would not prepare it)
/// or after; only the first may be asked again at no cost.
pub(super) fn approval(view: Handle, q: &Request) -> Result<Page, Failure> {
    let mut b = [0; MAX];
    let n = q.encode(&mut b)?;
    let h = privilege::request(
        view,
        q.op.action(),
        &q.target(),
        deadline_after(if q.op == Op::Purge {
            180_000_000_000
        } else {
            120_000_000_000
        }),
    )
    .map_err(Failure::Unprepared)?;
    Ok(exchange(h, &mut b[..n], false, q.op == Op::Purge)?)
}

/// `status PATH`: opened read-only through the namespace as the caller,
/// so the service answers only the file's owner (design Q9).
pub(super) fn file_status(view: Handle, path: String) -> Result<(), Status> {
    use std::time::SystemTime;
    let absolute = std::path::absolute(&path).map_err(|_| BAD_MESSAGE)?;
    let name = absolute.to_str().ok_or(BAD_MESSAGE)?;
    let (file, kind) = ns::open(view, name, 0, deadline_after(5_000_000_000))?;
    let report = if kind == sumi_proto::kind::FILE {
        integrity::collect(|q| {
            ask(
                file,
                |b| q.encode(b),
                sumi_proto::kura::integrity::Page::decode,
            )
        })
    } else {
        Err(sumi_proto::UNSUPPORTED)
    };
    let _ = handle_close(file);
    // Only for the age: `show` refuses a clock before 2000 or behind the record.
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|time| u64::try_from(time.as_nanos()).ok());
    let zone = tools::system::local_zone();
    report?.show(&path, now, &zone, |line| println!("{line}"));
    // A read-only mount keeps this evidence in memory only (6I-10). The public state says
    // whether the pool is read-only; without an answer the report stands as it is.
    if let Ok(page) = unprivileged(view, &Request::new(Op::Health))
        && let Some(line) = integrity::unsaved(&page)
    {
        println!("{line}");
    }
    Ok(())
}

/// The public state word: any caller, its own /home connection.
pub(super) fn health(view: Handle) -> Result<(), Status> {
    let page = unprivileged(view, &Request::new(Op::Health))?;
    for line in maintenance::public_state(page)? {
        println!("{line}");
    }
    Ok(())
}

/// `status` in the recovery console (6J-7): the public state from the rescue tree
/// connection `tree`.
pub(super) fn health_on(tree: Handle) -> Result<(), Status> {
    let page = ask(tree, |b| Request::new(Op::Health).encode(b), Page::decode)?;
    for line in maintenance::public_state(page)? {
        println!("{line}");
    }
    Ok(())
}

/// The recovery console's rescue tree connection (6J-7): the first node below
/// `sumi_config::RESCUE_POOL` that opens, when the view has no `/home` (the installed system
/// always has one); `None` otherwise.
pub(super) fn rescue_tree(view: Handle) -> Option<Handle> {
    match ns::open(view, "/home", dir::DIRECTORY, deadline_after(5_000_000_000)) {
        Ok((h, _)) => {
            let _ = handle_close(h);
            return None;
        }
        Err(s) if s != sumi_proto::NOT_FOUND => return None,
        Err(_) => {}
    }
    sumi_config::RESCUE_NODES
        .iter()
        .filter(|n| **n != sumi_config::STORAGE_NODE_NAME)
        .find_map(|node| {
            let path = format!("{}/{node}", sumi_config::RESCUE_POOL);
            ns::open(view, &path, dir::DIRECTORY, deadline_after(5_000_000_000))
                .ok()
                .map(|(h, _)| h)
        })
}

/// Installed maintenance uses privd approval and the caller's home for
/// polls. Recovery offers a redacted check and a password-gated report.
pub(super) fn maintain(
    view: Option<Handle>,
    q: Request,
    tree: Option<Handle>,
) -> Result<(), Status> {
    let asked = q.clone();
    if q.op == Op::Check {
        eprintln!("Checking the pool. Keep this running: the check stops when this command stops.");
    }
    let mut poll_conn = None;
    let result = maintenance::run(
        q,
        nonce,
        || std::thread::sleep(PREPARE_PACE),
        |route, q| match (route, view, tree) {
            (_, _, Some(tree)) if q.op == Op::PoolStatus => {
                let mut msg = [0; MAX];
                let n = q.encode(&mut msg)?;
                let mut reply = [0; MAX];
                let n = rescue::proof::ask(tree, &mut msg[..n], &mut reply)?;
                Ok(Page::decode(&reply[..n])?)
            }
            (_, _, Some(tree)) => {
                if route == Route::Poll {
                    std::thread::sleep(POLL_PACE);
                }
                let page = ask(tree, |b| q.encode(b), Page::decode)?;
                // Never print a detailed check from an older service.
                rescue::link::check_page(page.clone(), q.value)?;
                Ok(page)
            }
            (Route::Revision, Some(view), None) => Ok(unprivileged(view, q)?),
            (Route::Approval, Some(view), None) => approval(view, q),
            (Route::Poll, Some(view), None) => {
                let h = match poll_conn {
                    Some(h) => h,
                    None => *poll_conn.insert(home(view)?),
                };
                std::thread::sleep(POLL_PACE);
                Ok(ask(h, |b| q.encode(b), Page::decode)?)
            }
            (_, None, None) => Err(UNAVAILABLE.into()),
        },
    );
    if let Some(h) = poll_conn {
        let _ = handle_close(h);
    }
    let row = result.map_err(|f| {
        if let Some(line) = f.explain(&asked) {
            eprintln!("kura: {line}");
        }
        f.status()
    })?;
    let hint = matches!(&row, Row::Report { text, .. } if maintenance::convertible(text));
    match row {
        Row::Applied { commit, .. } => println!("{}", maintenance::done(&asked, commit)),
        row @ Row::Systems { .. } if asked.op.changes() => {
            println!("{}", system::done(&asked));
            show(row)
        }
        row => show(row),
    }
    if asked.op == Op::Protection && hint {
        println!(
            "To convert existing data, run kura protect {} start",
            asked.volume
        );
    }
    Ok(())
}

pub(super) fn show(row: Row) {
    match row {
        Row::End => (),
        Row::Volume {
            name,
            uuid,
            logical,
            live,
            history,
            automatic,
            charged,
            limit,
            warning,
            reserve,
            jobs,
            total,
            free,
            pending,
            system,
        } => {
            println!(
                "{name} {:032x}  logical {logical}  live {live}  history {history}  automatic {automatic}",
                u128::from_be_bytes(uuid)
            );
            let state = if limit != 0 && charged > limit {
                " OVER LIMIT"
            } else if warning != 0 && charged >= warning {
                " WARNING"
            } else {
                ""
            };
            println!(
                "charged {charged}  limit {limit}  warning {warning}  reserve {reserve}  jobs {jobs}{state}"
            );
            println!("pool {total}  free {free}  pending {pending}  system reserve {system}");
        }
        Row::Point {
            name,
            guid,
            number,
            kind,
            cut,
            holds,
            unique,
            removed,
            trace,
        } => {
            let ty = match kind {
                1 => "manual",
                2 => "automatic",
                3 => "protected",
                _ => "unknown",
            };
            let state = if removed { " removing" } else { "" };
            println!(
                "{number} {name} {ty} {:032x} cut {cut} holds {holds} unique {unique}{state}",
                u128::from_be_bytes(guid)
            );
            if !trace.is_empty() {
                println!("  {trace}");
            }
        }
        Row::Applied { id, commit } => {
            println!("committed {commit} {:032x}", u128::from_be_bytes(id))
        }
        Row::Version {
            name,
            guid,
            number,
            identity,
            size,
            mtime,
            ctime,
        } => println!(
            "{number} {name} {size} bytes modified {mtime} changed {ctime} {:032x} version {:032x}",
            u128::from_be_bytes(guid),
            u128::from_be_bytes(identity)
        ),
        Row::Report { text, .. } => println!("{text}"),
        Row::Health { state, read_only } => {
            for line in maintenance::health(state, read_only) {
                println!("{line}");
            }
        }
        Row::Systems { systems, more } => {
            for line in system::lines(&systems, more) {
                println!("{line}");
            }
        }
    }
}
/// One call on `h`, which stays open: a file or poll connection serves
/// several pages. The checked reply bytes.
pub(super) fn request<'a>(
    h: Handle,
    msg: &mut [u8],
    b: &'a mut [u8; MAX],
    maintenance: bool,
) -> Result<&'a [u8], Status> {
    let reply = call(
        h,
        msg,
        &[],
        b,
        &mut [],
        deadline_after(if maintenance {
            120_000_000_000
        } else {
            10_000_000_000
        }),
    );
    let info = reply.map_err(|_| UNAVAILABLE)?;
    let bytes = b.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
    let header = Header::decode(bytes)?;
    let req = Header::decode(msg)?;
    if header.ordinal != req.ordinal
        || header.txid != req.txid
        || header.flags != 0
        || info.handles != 0
    {
        return Err(BAD_MESSAGE);
    }
    if header.status != OK {
        return Err(header.status);
    }
    Ok(bytes)
}
pub(super) fn exchange(
    h: Handle,
    msg: &mut [u8],
    versions: bool,
    maintenance: bool,
) -> Result<Page, Status> {
    let mut b = [0; MAX];
    let reply = request(h, msg, &mut b, maintenance);
    let _ = handle_close(h);
    let bytes = reply?;
    if versions {
        Ok(VersionPage::decode(bytes)?.0)
    } else {
        Page::decode(bytes)
    }
}
pub(super) fn unprivileged(view: Handle, q: &Request) -> Result<Page, Status> {
    let mut b = [0; MAX];
    let n = q.encode(&mut b)?;
    exchange(home(view)?, &mut b[..n], false, q.op == Op::Purge)
}
/// A random operation nonce, never zero.
pub(super) fn nonce() -> Result<u64, Status> {
    let mut b = [0; 8];
    random_get(&mut b).map_err(from_error)?;
    Ok(u64::from_le_bytes(b).max(1))
}
/// The caller's own /home connection.
pub(super) fn home(view: Handle) -> Result<Handle, Status> {
    let (h, _) = ns::open(view, "/home", dir::DIRECTORY, deadline_after(5_000_000_000))?;
    Ok(h)
}
/// One encoded request on `h`, which stays open, and its decoded reply.
pub(super) fn ask<T>(
    h: Handle,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    decode: impl FnOnce(&[u8]) -> Result<T, Status>,
) -> Result<T, Status> {
    let mut msg = [0; MAX];
    let n = encode(&mut msg)?;
    let mut reply = [0; MAX];
    decode(request(h, &mut msg[..n], &mut reply, false)?)
}
