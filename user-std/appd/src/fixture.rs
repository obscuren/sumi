//! Agent for the disposable desktop boot. This code never enters the
//! shipped image. Exercise a real bundle in an exclusive private directory.
mod trigger;
use super::guest::*;
use appd::{Outcome, Profile, STARTUP};
use std::{fs, os::sumi::fs::PermissionsExt};
use sumi_bundle::{
    catalogue::{Catalogue, Location, Origin},
    guest::pin_static,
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
fn issuer_test(log: Handle, view: Handle, root: Handle, parent: Handle) -> Result<(), String> {
    use sumi_proto::app::control::{Answer, Open, ResultCode, SIZE};
    use sumi_rt::{
        MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_create, channel_read, channel_write,
        wait_one,
    };
    let (local, remote) = channel_create().map_err(err)?;
    let (local, remote) = (own(local), own(remote));
    let worker = std::thread::spawn(move || -> Result<(), String> {
        let mut b = [0; SIZE];
        for (serial, name) in [(1, "Missing.app"), (2, "Notes.app"), (3, "Notes.app")] {
            let n = Open {
                serial,
                target: 0,
                directory: name,
                intent: Intent::Launch,
            }
            .encode(&mut b)
            .map_err(err)?;
            channel_write(raw(&remote), &b[..n], &[]).map_err(err)?;
        }
        let mut first = None;
        for id in 1..=3 {
            wait_one(
                raw(&remote),
                SIG_READABLE | SIG_PEER_CLOSED,
                deadline_after(STARTUP),
            )
            .map_err(err)?;
            let mut info = MsgInfo::default();
            channel_read(raw(&remote), &mut b, &mut [], &mut info).map_err(err)?;
            let a = Answer::decode(&b[..info.bytes as usize]).map_err(err)?;
            require(a.serial == id)?;
            match id {
                1 => require(a.result == ResultCode::Stale)?,
                2 => {
                    require(a.result == ResultCode::Handled)?;
                    first = Some(a.instance);
                }
                _ => require(a.result == ResultCode::Handled && first == Some(a.instance))?,
            }
        }
        Ok(())
    });
    let result = crate::driver::serve(raw(&local), root, view, parent);
    drop(local);
    worker
        .join()
        .map_err(|_| "issuer thread failed".to_owned())??;
    result.map_err(err)?;
    let _ = debug_write(
        log,
        "issuer missing bundle refused and two launches coalesced",
    );
    Ok(())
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
    issuer_test(log, view, raw(&root), parent)?;
    drop(root);
    for f in [exe, manifest] {
        fs::remove_file(f).map_err(err)?;
    }
    for d in [format!("{dir}/bin"), dir, path] {
        fs::remove_dir(d).map_err(err)?;
    }
    let _ = debug_write(log, "bundle replacement and both entry points passed");
    trigger::exercise(view, log, outgoing)
}
