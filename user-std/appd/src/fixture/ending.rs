//! Real, separate clients and a login-owner channel that is never
//! supplied to a program. No control request goes through Fude.
use super::*;
use std::os::sumi::handle::OwnedHandle;
use sumi_exchange::ending::{Frame, Kind, MAX};
use sumi_proto::app::{
    control::{Answer, Open, ResultCode, SIZE},
    termination::Attempt,
};
use sumi_rt::{
    MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_create, channel_read, channel_write, wait_one,
};
type Check<T> = Result<T, String>;
fn pair() -> Check<(OwnedHandle, OwnedHandle)> {
    let (a, b) = channel_create().map_err(err)?;
    Ok((own(a), own(b)))
}
fn recv(h: Handle) -> Check<Vec<u8>> {
    wait_one(
        h,
        SIG_READABLE | SIG_PEER_CLOSED,
        deadline_after(10_000_000_000),
    )
    .map_err(err)?;
    let mut b = vec![0; MAX];
    let mut info = MsgInfo::default();
    channel_read(h, &mut b, &mut [], &mut info).map_err(err)?;
    require(info.stamp.pid != 0)?;
    b.truncate(info.bytes as usize);
    Ok(b)
}
fn launch(h: Handle, serial: u64, name: &str, expect: ResultCode) -> Check<u64> {
    let mut b = [0; SIZE];
    let n = Open {
        serial,
        target: 0,
        directory: name,
        intent: Intent::Launch,
    }
    .encode(&mut b)
    .map_err(err)?;
    channel_write(h, &b[..n], &[]).map_err(err)?;
    let result = Answer::decode(&recv(h)?).map_err(err)?;
    if result.result != expect || result.serial != serial {
        return Err(format!("launch {name} {result:?}"));
    }
    Ok(result.instance)
}
fn next(h: Handle) -> Check<Frame> {
    Frame::decode(&recv(h)?).map_err(err)
}
fn send(h: Handle, serial: u64, kind: Kind, attempt: Option<Attempt>) -> Check<()> {
    let b = Frame::request(serial, kind, attempt)
        .encode()
        .map_err(err)?;
    channel_write(h, &b, &[]).map_err(err)
}
fn prepare(h: Handle, serial: u64, kind: Kind, id: u64) -> Check<Attempt> {
    send(h, serial, kind, None)?;
    let mut pair = false;
    for _ in 0..8 {
        let report = next(h)?;
        require(report.serial == serial && report.kind == Kind::Progress)?;
        if report.blockers.len() == 2 {
            pair = true
        }
        if kind == Kind::Logout && report.pending == 1 && report.blockers == [id]
            || kind == Kind::Shutdown && report.blockers.is_empty()
        {
            require(pair)?;
            return report.attempt.ok_or("no attempt".into());
        }
    }
    Err("missing prepare result".into())
}
fn data_dir(name: &str) -> Check<std::path::PathBuf> {
    use appd::policy::store;
    let dir = std::path::Path::new(store::DIRECTORY).join("0");
    let (registry, _) = store::load(&dir, 0)
        .map_err(err)?
        .ok_or("missing session registry")?;
    let at = Location::new(Origin::Home, name).map_err(err)?;
    let rec = registry.get(&at).ok_or("missing participant")?;
    let id = rec
        .installation
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok(dir.join(format!("state-{id}")))
}
fn sequence(log: Handle, issuer: Handle, control: Handle, force: bool) -> Check<()> {
    let writer = launch(issuer, 1, "Writer.app", ResultCode::Handled)?;
    let helper = launch(issuer, 2, "Helper.app", ResultCode::Handled)?;
    require(writer != helper)?;
    let attempt = prepare(control, 1, Kind::Logout, writer)?;
    if force {
        send(control, 2, Kind::Force, Some(attempt))?;
        require(next(control)? == Frame::request(2, Kind::Finished, Some(attempt)))?;
        return Ok(());
    }
    launch(issuer, 3, "Writer.app", ResultCode::Busy)?;
    for (serial, kind, reply) in [
        (2, Kind::Commit, Kind::Refused),
        (3, Kind::Abort, Kind::Cancelled),
        (4, Kind::Force, Kind::Refused),
    ] {
        send(control, serial, kind, Some(attempt))?;
        require(next(control)? == Frame::request(serial, reply, Some(attempt)))?;
    }
    require(launch(issuer, 4, "Writer.app", ResultCode::Handled)? == writer)?;
    require(launch(issuer, 5, "Helper.app", ResultCode::Handled)? == helper)?;
    let _ = debug_write(log, "logout cancelled and both windows reopened");
    // Release Helper's simulated Cancel button only once the broker has
    // observed Writer's outstanding save. Neither app gets owner authority.
    let button = data_dir("Helper.app")?.join("cancel");
    require(!button.try_exists().map_err(err)?)?;
    send(control, 5, Kind::Logout, None)?;
    let peer = loop {
        let report = next(control)?;
        require(report.serial == 5 && report.kind == Kind::Progress)?;
        require(
            report.blockers.len() == 2
                && report.blockers.contains(&writer)
                && report.blockers.contains(&helper),
        )?;
        if report.pending == 2 {
            break report.attempt.ok_or("missing peer attempt")?;
        }
    };
    require(peer.session == attempt.session && peer.number > attempt.number)?;
    fs::write(&button, b"cancel").map_err(err)?;
    require(next(control)? == Frame::request(5, Kind::Cancelled, Some(peer)))?;
    fs::remove_file(button).map_err(err)?;
    require(launch(issuer, 6, "Writer.app", ResultCode::Handled)? == writer)?;
    require(launch(issuer, 7, "Helper.app", ResultCode::Handled)? == helper)?;
    require(
        !data_dir("Writer.app")?
            .join("saved")
            .try_exists()
            .map_err(err)?,
    )?;
    let _ = debug_write(
        log,
        "peer cancelled pending save and both drafts survived stale votes",
    );
    let new = prepare(control, 6, Kind::Shutdown, writer)?;
    require(new.session == attempt.session && new.number > peer.number)?;
    send(control, 7, Kind::Commit, Some(new))?;
    require(next(control)? == Frame::request(7, Kind::Finished, Some(new)))
}
pub(super) fn exercise(
    log: Handle,
    view: Handle,
    root: Handle,
    parent: Handle,
    path: &str,
    source: &str,
) -> Check<()> {
    for name in ["Writer", "Helper"] {
        let dir = format!("{path}/{name}.app");
        fs::create_dir(&dir).map_err(err)?;
        fs::create_dir(format!("{dir}/bin")).map_err(err)?;
        let text = include_str!("../../../sumi-bundle/fixtures/Notes.app/app.toml")
            .replace("notes", &name.to_ascii_lowercase())
            .replace("Notes", name);
        fs::write(format!("{dir}/app.toml"), text).map_err(err)?;
        let exe = format!("{dir}/bin/{}", name.to_ascii_lowercase());
        fs::write(&exe, fs::read(source).map_err(err)?).map_err(err)?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).map_err(err)?;
    }
    for force in [false, true] {
        let (issuer, launches) = pair()?;
        let (session, owner) = pair()?;
        let limits = sumi_rt::job_info(parent).map_err(err)?;
        let jobs = own(sumi_rt::job_create(parent, &limits, 0).map_err(err)?);
        let worker = std::thread::spawn(move || sequence(log, raw(&launches), raw(&owner), force));
        let result =
            crate::driver::serve_session(raw(&issuer), root, view, raw(&jobs), Some(session));
        drop(issuer);
        worker.join().map_err(|_| "session owner panic")??;
        result.map_err(err)?;
        let until = deadline_after(3_000_000_000);
        loop {
            let u = sumi_rt::job_usage(raw(&jobs)).map_err(err)?;
            if u.processes == 0 && u.threads == 0 && u.frames == 0 && u.kernel_bytes == 0 {
                break;
            }
            if clock_get() >= until {
                return Err("ending jobs still charged".into());
            }
            std::thread::yield_now();
        }
        if force {
            let _ = debug_write(log, "ending jobs drained to zero after force");
        }
        for name in ["Writer.app", "Helper.app"] {
            let data = data_dir(name)?;
            if force && name == "Writer.app" {
                require(!data.join("ended").try_exists().map_err(err)?)?;
                require(!data.join("saved").try_exists().map_err(err)?)?;
                require(fs::read(data.join("saving")).map_err(err)? == b"revision 1")?;
                fs::remove_file(data.join("saving")).map_err(err)?;
                continue;
            }
            let expected = if force { b"forced" } else { b"commit" };
            require(fs::read(data.join("ended")).map_err(err)? == expected)?;
            fs::remove_file(data.join("ended")).map_err(err)?;
            if name == "Writer.app" {
                require(fs::read(data.join("saved")).map_err(err)? == b"revision 1 edited")?;
                fs::remove_file(data.join("saved")).map_err(err)?;
            }
        }
        let _ = debug_write(
            log,
            if force {
                "forced exit drained blocked participant"
            } else {
                "saved revision and committed both participants"
            },
        );
    }
    for name in ["Writer", "Helper"] {
        let dir = format!("{path}/{name}.app");
        fs::remove_file(format!("{dir}/bin/{}", name.to_ascii_lowercase())).map_err(err)?;
        fs::remove_file(format!("{dir}/app.toml")).map_err(err)?;
        fs::remove_dir(format!("{dir}/bin")).map_err(err)?;
        fs::remove_dir(dir).map_err(err)?;
    }
    Ok(())
}
