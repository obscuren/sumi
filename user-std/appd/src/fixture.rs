//! Agent for the disposable desktop boot. This code never enters the
//! shipped image. Exercise a real bundle in an exclusive private directory.
mod actions;
mod documents;
mod editor;
mod ending;
pub(super) mod terminal;
mod trigger;
use super::guest::*;
use appd::{Outcome, Profile, STARTUP};
use std::{fs, os::sumi::fs::PermissionsExt};
use sumi_bundle::{
    catalogue::{Catalogue, Location, Origin},
    guest::{icon, pin, pin_code, pin_static},
    installation::Registry,
};
use sumi_proto::app::{Intent, Reply};
use sumi_rt::{Handle, clock_get, deadline_after, debug_format, debug_write, ns, quota_create};
fn require(b: bool) -> Result<(), String> {
    if b {
        Ok(())
    } else {
        Err("unexpected lifecycle result".into())
    }
}
fn err(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}
fn issuer_test(
    log: Handle,
    view: Handle,
    root: Handle,
    parent: Handle,
    name: &'static str,
    reset: bool,
    documents: Option<[(std::os::sumi::handle::OwnedHandle, &'static str); 3]>,
) -> Result<(), String> {
    use std::{collections::BTreeSet, ops::RangeInclusive};
    use sumi_exchange::open::{self, App, Keep, Request};
    use sumi_proto::app::control::{Answer, Open, ResultCode, SIZE};
    use sumi_rt::{
        MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_create, channel_read, channel_write,
        wait_one,
    };
    let (local, remote) = channel_create().map_err(err)?;
    let (local, remote) = (own(local), own(remote));
    let worker = std::thread::spawn(move || -> Result<(), String> {
        let with_files = documents.is_some();
        let mut files = documents.into_iter().flatten();
        let mut send = |serial| -> Result<(), String> {
            let document = if serial == 1 { None } else { files.next() };
            let mut b = vec![0; SIZE];
            if let Some((f, file)) = document {
                use std::os::sumi::handle::IntoRawHandle;
                let app = App {
                    origin: None,
                    directory: name,
                };
                let q = Request::File {
                    serial,
                    name: file,
                    app: Some(app),
                    mime: None,
                    keep: Keep::No,
                };
                channel_write(raw(&remote), &q.encode().map_err(err)?, &[raw(&f)]).map_err(err)?;
                let _ = f.into_raw_handle();
                return Ok(());
            }
            let n = Open {
                serial,
                target: 0,
                directory: if serial == 1 { "Missing.app" } else { name },
                intent: Intent::Launch,
            }
            .encode(&mut b)
            .map_err(err)?;
            channel_write(raw(&remote), &b[..n], &[]).map_err(err)
        };
        // The serial, and what an `Open` was answered. Any other answer to a file
        // than that the app has it is an error.
        let next = || -> Result<(u64, Option<Answer>), String> {
            let mut b = vec![0; open::ANSWER_MAX];
            wait_one(
                raw(&remote),
                SIG_READABLE | SIG_PEER_CLOSED,
                deadline_after(if name == "Snow.app" {
                    125_000_000_000
                } else {
                    // The worker's time comes on top.
                    2 * STARTUP
                }),
            )
            .map_err(err)?;
            let mut info = MsgInfo::default();
            channel_read(raw(&remote), &mut b, &mut [], &mut info).map_err(err)?;
            let b = &b[..info.bytes as usize];
            match open::Answer::decode(b) {
                Ok((serial, open::Answer::Opened { unsaved: None, .. })) => Ok((serial, None)),
                Ok((_, other)) => Err(format!("issuer {name} file {other:?}")),
                Err(_) => {
                    let a = Answer::decode(b).map_err(err)?;
                    Ok((a.serial, Some(a)))
                }
            }
        };
        let mut first = None;
        let mut expect = |serials: RangeInclusive<u64>| -> Result<(), String> {
            let mut owed: BTreeSet<u64> = serials.collect();
            while let Some(&oldest) = owed.first() {
                let (serial, answer) = next()?;
                // Two workers look at two files, so either can be first.
                require(serial == oldest || with_files)?;
                require(owed.remove(&serial))?;
                let Some(a) = answer else { continue };
                if serial == 1 {
                    require(a.result == ResultCode::Stale)?;
                } else if a.result != ResultCode::Handled {
                    return Err(format!("issuer {name} launch {:?}", a.result));
                } else {
                    // An instance has the number of the request that started it.
                    // Files are answered without one. So with files, this is the
                    // bare launch, and it must have reached the app that the very
                    // first file started. A second instance has a higher number.
                    require(!with_files || a.instance == 1)?;
                    require(*first.get_or_insert(a.instance) == a.instance)?;
                }
            }
            Ok(())
        };
        // Pipeline the first two opens before reading either reply.
        for serial in 1..=3 {
            send(serial)?;
        }
        expect(1..=3)?;
        if with_files {
            // Both documents have been handled by the same ready client, which
            // fails if one is missing. Submit a third while it runs, then a bare
            // launch. That needs no worker, so it would overtake the file.
            let _ = debug_write(log, "first two documents handled by one instance");
            for serial in [4, 5] {
                send(serial)?;
                expect(serial..=serial)?;
            }
        }
        if reset {
            let _ = debug_write(log, "installed Snow subscribed to geometry");
            revoke(raw(&remote), first.ok_or("no instance")?)?;
        }
        Ok(())
    });
    let result = crate::driver::serve(raw(&local), root, view, parent);
    drop(local);
    worker
        .join()
        .map_err(|_| "issuer thread failed".to_owned())??;
    result.map_err(err)?;
    let _ = debug_write(log, "issuer missing bundle refused and requests coalesced");
    Ok(())
}
fn revoke(h: Handle, instance: u64) -> Result<(), String> {
    use sumi_proto::app::{
        consent::{GEOMETRY, OVERLAY},
        control::{Answer, Open, ResultCode},
        permissions::{Operation, Place, Query, Record, SIZE},
    };
    use sumi_rt::{MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write, wait_one};
    let exchange = |b: &mut [u8], n| -> Result<usize, String> {
        channel_write(h, &b[..n], &[]).map_err(err)?;
        wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(STARTUP)).map_err(err)?;
        let mut info = MsgInfo::default();
        channel_read(h, b, &mut [], &mut info).map_err(err)?;
        Ok(info.bytes as usize)
    };
    let mut b = [0; SIZE];
    // Enumeration order is never authority. Locate Snow from its record.
    // `last` stops at the app before it, so the list goes on to Snow again.
    let mut last: Option<(bool, String)> = None;
    fn after(last: &Option<(bool, String)>) -> Operation<'_> {
        Operation::List(last.as_ref().map(|(home, directory)| Place {
            home: *home,
            directory,
        }))
    }
    let mut found = false;
    for serial in 4..20 {
        let len = Query {
            serial,
            op: after(&last),
        }
        .encode(&mut b)
        .map_err(err)?;
        let len = exchange(&mut b, len)?;
        let r = Record::decode(&b[..len]).map_err(err)?;
        if r.directory == "Snow.app" {
            found = true;
            break;
        }
        last = Some((r.place().home, r.directory.into()));
    }
    if !found {
        return Err("no Snow record".into());
    }
    let reopen = |serial, b: &mut [u8]| -> Result<(), String> {
        let n = Open {
            serial,
            target: instance,
            directory: "Snow.app",
            intent: Intent::Reopen,
        }
        .encode(b)
        .map_err(err)?;
        let n = exchange(b, n)?;
        let answer = Answer::decode(&b[..n]).map_err(err)?;
        require(
            answer.serial == serial
                && answer.instance == instance
                && answer.result == ResultCode::Handled,
        )
    };
    // Snow verifies the newly mapped neighbour before the permission reset.
    reopen(20, &mut b)?;
    for (serial, expected) in [(21, GEOMETRY | OVERLAY), (24, OVERLAY)] {
        let n = Query {
            serial,
            op: after(&last),
        }
        .encode(&mut b)
        .map_err(err)?;
        let n = exchange(&mut b, n)?;
        let r = Record::decode(&b[..n]).map_err(err)?;
        require(
            r.serial == serial
                && r.directory == "Snow.app"
                && r.allowed == expected
                && r.live == expected
                && r.denied == 0,
        )?;
        if serial == 21 {
            for (number, expected) in [(22, ResultCode::Stale), (23, ResultCode::Reset)] {
                let mut id = r.identity;
                if number == 22 {
                    id.code[0] ^= 1
                }
                let mut buf = [0; SIZE];
                let n = Query {
                    serial: number,
                    op: Operation::Reset(id, GEOMETRY),
                }
                .encode(&mut buf)
                .map_err(err)?;
                let n = exchange(&mut buf, n)?;
                let answer = Answer::decode(&buf[..n]).map_err(err)?;
                require(answer.serial == number && answer.result == expected)?;
            }
        }
    }
    reopen(25, &mut b)
}
// init launches this isolated disposable test issuer as UID zero.
fn checkpoint() -> Result<(), String> {
    use appd::{
        checkpoint::{Placement, Snapshot},
        policy::store,
    };
    let dir = std::path::Path::new(store::DIRECTORY).join("0");
    let (registry, _) = store::load(&dir, 0)
        .map_err(err)?
        .ok_or("missing private registry")?;
    let loc = Location::new(Origin::Home, "Snow.app").map_err(err)?;
    let rec = registry.get(&loc).ok_or("missing verified installation")?;
    let mut snapshot = Snapshot::new(0, true);
    snapshot
        .record(
            rec,
            1,
            Placement {
                x: 64,
                y: 90,
                width: 320,
                height: 200,
                output: 1,
                desktop: 2,
                mode: 1,
                prior: 1,
                minimized: false,
            },
            None,
        )
        .map_err(err)?;
    snapshot.save(&dir).map_err(err)
}
fn restored(root: Handle) -> Result<bool, String> {
    use appd::policy::{Check, Policy, Response, Rights, Scope, Subject, store};
    let dir = std::path::Path::new(store::DIRECTORY).join("0");
    if !dir.try_exists().map_err(err)? {
        return Ok(false);
    }
    let Some((registry, ledger)) = store::load(&dir, 0).map_err(err)? else {
        return Ok(false);
    };
    let mut catalogue = Catalogue::default();
    let until = deadline_after(STARTUP);
    catalogue.scan(Origin::Home, root, until).map_err(err)?;
    let loc = Location::new(Origin::Home, "Snow.app").map_err(err)?;
    let entry = catalogue.get(&loc).map_err(err)?;
    let Some(rec) = registry.get(&loc) else {
        return Ok(false);
    };
    let state = rec
        .installation
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let private = dir.join(format!("state-{state}"));
    require(fs::read(private.join("identity")).map_err(err)? == b"bin/snow")?;
    require(fs::read(private.join("remembered.txt")).map_err(err)? == b"remembered")?;
    require(private.join("bookmark").is_file())?;
    let set = pin_static(root, entry, 8 << 20, until).map_err(err)?;
    require(rec.manifest == set.source() && rec.code == set.digest())?;
    let rights = Rights::from([Scope::Overlay, Scope::Geometry(None)]);
    let mut q = Check {
        who: Subject {
            user: 0,
            installation: rec.installation,
            code: rec.code,
        },
        instance: sumi_proto::app::Instance {
            session: 1,
            serial: 1,
        },
        manifest: rec.manifest,
        requested: rights.clone(),
        declared: rights.clone(),
        ceiling: rights.clone(),
        interactive: false,
    };
    let mut policy = Policy::new(0, 1, Some(ledger));
    require(policy.check(q.clone(), clock_get()) == Response::Allowed(rights))?;
    let mut snapshot = appd::checkpoint::Snapshot::load(&dir, 0)
        .map_err(err)?
        .ok_or("missing session checkpoint")?;
    let mut stale = rec.clone();
    stale.code[0] ^= 1;
    require(
        snapshot
            .claim(&dir, &stale, 1, true, &[])
            .map_err(err)?
            .is_none(),
    )?;
    require(
        snapshot
            .claim(&dir, rec, 1, false, &[])
            .map_err(err)?
            .is_none(),
    )?;
    let saved = snapshot
        .claim(&dir, rec, 1, true, &[])
        .map_err(err)?
        .ok_or("missing eligible window")?;
    require(
        saved.placement.desktop == 2 && saved.placement.width == 320 && saved.document.is_none(),
    )?;
    snapshot.stable(&dir, saved).map_err(err)?;
    require(snapshot.stable(&dir, saved).is_err())?;
    q.who.code[0] ^= 1;
    require(policy.check(q, clock_get()) == Response::Denied)?;
    Ok(true)
}
fn confined(log: Handle, view: Handle, base: &str) -> Result<(), String> {
    use crate::files::confine;
    use sumi_proto::{dir, from_error};
    use sumi_rt::{Error, file};
    let denied = from_error(Error::AccessDenied);
    let until = deadline_after(STARTUP);
    let path = format!("{base}/authority-{}", clock_get());
    fs::create_dir(&path).map_err(err)?;
    let file = format!("{path}/payload");
    fs::write(&file, b"plain data").map_err(err)?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).map_err(err)?;
    let folder = own(ns::open(view, &path, dir::DIRECTORY, until).map_err(err)?.0);
    confine(raw(&folder), dir::Access::Data, until).map_err(err)?;
    let f = own(ns::open(raw(&folder), "payload", dir::WRITE, until)
        .map_err(err)?
        .0);
    require(file::get_snapshot(raw(&f), quota_create(1).map_err(err)?, until) == Err(denied))?;
    drop(f);
    confine(raw(&folder), dir::Access::ReadOnly, until).map_err(err)?;
    require(confine(raw(&folder), dir::Access::Data, until).is_err())?;
    let copy = own(ns::open(raw(&folder), "", dir::DIRECTORY, until)
        .map_err(err)?
        .0);
    require(
        matches!(ns::open(raw(&copy),"payload",dir::WRITE|dir::TRUNCATE,until),Err(e) if e==denied),
    )?;
    require(ns::open(raw(&copy), "../policy", 0, until).is_err())?;
    let f = own(ns::open(raw(&copy), "payload", 0, until).map_err(err)?.0);
    require(file::read_all(raw(&f), 128, until).map_err(err)? == b"plain data")?;
    require(file::get_snapshot(raw(&f), quota_create(1).map_err(err)?, until) == Err(denied))?;
    drop((f, copy, folder));
    fs::remove_file(file).map_err(err)?;
    fs::remove_dir(path).map_err(err)?;
    let _ = debug_write(
        log,
        "delegated data cannot become code or reopen for writing",
    );
    Ok(())
}

/// The manifest of Notes for the other bundles made here. They have no icon.
fn without_icon() -> String {
    include_str!("../../sumi-bundle/fixtures/Notes.app/app.toml")
        .replace("icon = \"icon.svg\"\n", "")
}
pub fn run(log: Handle, view: Handle, parent: Handle, outgoing: Handle) -> Result<(), String> {
    let tmp = own(ns::open_wait(view, "/tmp", 0, deadline_after(STARTUP))
        .map_err(err)?
        .0);
    drop(tmp);
    let source = fs::read("/boot/bin/windowprobe").map_err(err)?;
    let generation = clock_get().max(1);
    let path = format!("/tmp/appd-{generation}");
    fs::create_dir(&path).map_err(err)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).map_err(err)?;
    confined(log, view, &path).map_err(|why| format!("scratch restriction {why}"))?;
    confined(log, view, appd::policy::store::DIRECTORY)
        .map_err(|why| format!("state restriction {why}"))?;
    let dir = format!("{path}/Notes.app");
    fs::create_dir(&dir).map_err(err)?;
    fs::create_dir(format!("{dir}/bin")).map_err(err)?;
    let manifest = format!("{dir}/app.toml");
    fs::write(
        &manifest,
        include_bytes!("../../sumi-bundle/fixtures/Notes.app/app.toml"),
    )
    .map_err(err)?;
    let exe = format!("{dir}/bin/notes");
    let named_icon = format!("{dir}/icon.svg");
    let root = own(ns::open(view, &path, 0, deadline_after(STARTUP))
        .map_err(err)?
        .0);
    let mut catalogue = Catalogue::default();
    catalogue
        .scan(Origin::Home, raw(&root), deadline_after(STARTUP))
        .map_err(err)?;
    let entry = catalogue
        .get(&Location::new(Origin::Home, "Notes.app").map_err(err)?)
        .map_err(err)?;
    entry.manifest.supported(&[]).map_err(err)?;
    let mut namespace = [0; 32];
    namespace[..8].copy_from_slice(&generation.to_le_bytes());
    let mut registry = Registry::new(0, namespace).map_err(err)?;
    let mut broker = Broker::new(generation, 0).map_err(err)?;
    for intent in [Intent::Launch, Intent::Login] {
        fs::write(&exe, &source).map_err(err)?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).map_err(err)?;
        let code = pin_static(raw(&root), entry, 2 << 20, deadline_after(STARTUP)).map_err(err)?;
        if registry.get(&entry.location).is_none() {
            registry.install(entry, &code).map_err(err)?;
        }
        let record = registry.get(&entry.location).unwrap();
        let program = code
            .into_static(record.manifest, record.code)
            .map_err(err)?;
        // This must happen after review and before Command::spawn.
        fs::write(&exe, b"replaced after review").map_err(err)?;
        require(pin_static(raw(&root), entry, 2 << 20, deadline_after(STARTUP)).is_err())?;
        let profile = Profile {
            installation: record.installation,
            multiple: !entry.manifest.lifecycle.single_instance,
            document: true,
            background: false,
        };
        let now = clock_get();
        let until = deadline_after(STARTUP);
        let first = broker
            .submit(profile, None, intent, now, until, None)
            .map_err(|(e, _)| err(e))?;
        let second = broker
            .submit(profile, None, Intent::Launch, now, until, None)
            .map_err(|(e, _)| err(e))?;
        require(second.instance == first.instance && second.startup.is_none())?;
        let narrow =
            own(ns::derive(view, &[], &[], quota_create(64).map_err(err)?, until).map_err(err)?);
        let child = ChildJob::start(
            parent,
            program,
            &exe,
            narrow,
            (intent == Intent::Launch).then_some((view, 0)),
            first,
            &mut broker,
        )
        .map_err(|e| format!("spawn {e:?}"))?;
        child
            .receive(&mut broker, until)
            .map_err(|e| format!("ready {e:?}"))?;
        let resident = child.frames().map_err(err)?;
        if intent == Intent::Launch {
            child.restrict(0).map_err(err)?;
            require(child.restrict(sumi_proto::app::consent::OVERLAY).is_err())?;
        }
        for t in [first, second] {
            require(child.deliver(&mut broker).map_err(err)?)?;
            child
                .receive(&mut broker, until)
                .map_err(|e| format!("reply {e:?}"))?;
            require(broker.take(t.id) == Some(Outcome::Replied(Reply::Handled)))?;
        }
        let pid = child.owner.pid;
        child
            .finish(&mut broker, until)
            .map_err(|e| format!("drain {e:?}"))?;
        let _ = debug_format(
            log,
            format_args!("frozen {intent:?} and reopen pid={pid} resident={resident} drained"),
        );
    }
    fs::write(&exe, &source).map_err(err)?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).map_err(err)?;
    let resources = format!("{dir}/resources");
    fs::create_dir(&resources).map_err(err)?;
    let private_icon = format!("{resources}/icon");
    fs::write(&private_icon, b"original").map_err(err)?;
    // As in the middle of a copy: only the icon that the manifest names is missing.
    let start = || pin(raw(&root), view, entry, 2 << 20, deadline_after(STARTUP)).map(drop);
    require(start() == Err(sumi_bundle::Error::Missing))?;
    let whole = icon(raw(&root), entry, deadline_after(STARTUP));
    require(whole == Err(sumi_bundle::Error::Missing))?;
    pin_code(raw(&root), view, entry, 2 << 20, deadline_after(STARTUP)).map_err(err)?;
    fs::write(&named_icon, b"<svg/>").map_err(err)?;
    start().map_err(err)?;
    let _ = debug_write(log, "application without its icon refused");
    issuer_test(log, view, raw(&root), parent, "Notes.app", false, None)?;
    require(fs::read(&private_icon).map_err(err)? == b"original")?;

    let snow = format!("{path}/Snow.app");
    fs::create_dir(&snow).map_err(err)?;
    fs::create_dir(format!("{snow}/bin")).map_err(err)?;
    let frozen = format!("{snow}/bin/snow");
    let file = format!("{snow}/app.toml");
    let text = without_icon()
        .replace("Notes", "Snow")
        .replace("notes", "snow");
    fs::write(&file,format!("{text}\n[permissions.essential]\noverlay = \"Draw snow.\"\ngeometry = \"Follow visible windows.\"\n")).map_err(err)?;
    fs::write(&frozen, &source).map_err(err)?;
    fs::set_permissions(&frozen, fs::Permissions::from_mode(0o755)).map_err(err)?;
    drop(source);
    if restored(raw(&root))? {
        let _ = debug_write(log, "checkpoint revalidated after reboot");
        let _ = debug_write(log, "Kura policy recovered for verified overlay");
        trigger::wait_for_reset(outgoing)?;
        issuer_test(log, view, raw(&root), parent, "Snow.app", true, None)?;
        let _ = debug_write(log, "private bookmark rejected replacement after reboot");
        let _ = debug_write(log, "running overlay lost only the reset permission");
        return Ok(());
    }
    let _ = debug_write(log, "bundle replacement and both entry points passed");
    trigger::exercise(view, log, outgoing, parent)?;
    for _ in 0..2 {
        issuer_test(log, view, raw(&root), parent, "Snow.app", false, None)?;
    }
    checkpoint()?;
    let _ = debug_write(log, "approved overlay twice across session restart");
    let map = format!("{path}/Map.app");
    fs::create_dir(&map).map_err(err)?;
    fs::create_dir(format!("{map}/bin")).map_err(err)?;
    let executable = format!("{map}/bin/map");
    let spec = format!("{map}/app.toml");
    let optional = without_icon()
        .replace("Notes", "Map")
        .replace("notes", "map")
        .replace("hotkey =", "geometry =")
        .replace(
            "Create a note from another application",
            "Show outlines of visible windows.",
        );
    fs::write(&spec, optional).map_err(err)?;
    fs::write(&executable, fs::read(&exe).map_err(err)?).map_err(err)?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).map_err(err)?;
    issuer_test(log, view, raw(&root), parent, "Map.app", false, None)?;
    let _ = debug_write(log, "application open handled and replay denied");
    let _ = debug_write(log, "optional geometry accepted and gesture replay refused");
    documents::exercise(log, view, raw(&root), parent)?;
    editor::exercise(log, view, parent).map_err(|why| format!("editor {why}"))?;
    editor::watches(log, view, parent).map_err(|why| format!("watch {why}"))?;
    editor::components(view, parent).map_err(|why| format!("component {why}"))?;
    let _ = debug_write(log, "component queues and three lease lifetimes verified");
    editor::bar(log, view, parent).map_err(|why| format!("bar {why}"))?;
    editor::launcher(log, view, raw(&root), parent).map_err(|why| format!("launcher {why}"))?;
    actions::exercise(log, view, raw(&root), parent, &path, &exe)?;
    ending::exercise(log, view, raw(&root), parent, &path, &exe)
        .map_err(|e| format!("session {e}"))?;
    fs::remove_file(private_icon).map_err(err)?;
    fs::remove_dir(resources).map_err(err)?;
    drop(root);
    for f in [exe, named_icon, manifest, frozen, file, executable, spec] {
        fs::remove_file(f).map_err(err)?;
    }
    for d in [
        format!("{dir}/bin"),
        dir,
        format!("{snow}/bin"),
        snow,
        format!("{map}/bin"),
        map,
        path,
    ] {
        fs::remove_dir(d).map_err(err)?;
    }
    Ok(())
}
