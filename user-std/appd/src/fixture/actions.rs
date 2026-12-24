use super::*;
use std::os::sumi::handle::OwnedHandle;
use sumi_proto::app::{
    Instance,
    action::{Body, Call, MAX, Message, Value},
    control::{Answer, Open, ResultCode as Code},
};
use sumi_rt::{
    MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_create, channel_read, channel_write, wait_one,
};
const AUTO: Instance = Instance {
    session: 0,
    serial: 0,
};
const NAME: &str = "Meter.app";
fn exchange(h: Handle, buf: &mut [u8], n: usize) -> Result<usize, String> {
    channel_write(h, &buf[..n], &[]).map_err(err)?;
    wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(STARTUP)).map_err(err)?;
    let mut info = MsgInfo::default();
    channel_read(h, buf, &mut [], &mut info).map_err(err)?;
    Ok(info.bytes as usize)
}
fn run(h: Handle) -> Result<(), String> {
    let issue = |serial, target, body, expected: Option<Code>| -> Result<Option<Message>, String> {
        // List returns a running entry or Stale at the end of enumeration.
        let listing = matches!(body, Body::List(_));
        let mut buf = vec![0; MAX];
        let n = Message {
            serial,
            target,
            body,
        }
        .encode(&mut buf)
        .map_err(err)?;
        let n = exchange(h, &mut buf, n).map_err(|why| format!("action {serial} {why}"))?;
        if let Ok(a) = Answer::decode(&buf[..n]) {
            if a.serial != serial || Some(a.result) != expected.or(listing.then_some(Code::Stale)) {
                return Err(format!("action {serial} unexpected {a:?}"));
            }
            return Ok(None);
        }
        let m = Message::decode(&buf[..n], 0).map_err(err)?;
        require(m.serial == serial && expected.is_none())?;
        Ok(Some(m))
    };
    let send = |name: &str, arguments| Body::Send {
        directory: NAME.into(),
        call: Call {
            name: name.into(),
            arguments,
        },
    };
    issue(1, AUTO, send("new-document", vec![]), Some(Code::Denied))?;
    issue(
        2,
        AUTO,
        send("double", vec![Value::Boolean(true)]),
        Some(Code::Unsupported),
    )?;
    let first =
        issue(3, AUTO, send("double", vec![Value::Integer(21)]), None)?.ok_or("no result")?;
    let id = first.target;
    require(id != AUTO && first.body == Body::Result(Value::Integer(42)))?;
    let running = issue(4, AUTO, Body::List(0), None)?.ok_or("not running")?;
    require(
        running.target == id
            && running.body
                == Body::Running {
                    directory: NAME.into(),
                    home: true,
                    background: true,
                    ready: true,
                },
    )?;
    // Nothing runs after it.
    issue(5, AUTO, Body::List(id.serial), Some(Code::Stale))?;
    let desc = issue(6, id, Body::Describe(0), None)?.ok_or("not discovered")?;
    require(
        desc.target == id
            && matches!(desc.body,Body::Description{method,label} if method.name=="double"&&label=="Double an integer"),
    )?;
    issue(7, id, Body::Describe(1), Some(Code::Unsupported))?;
    issue(8, id, send("new-document", vec![]), Some(Code::Denied))?;
    issue(9, id, send("ignored", vec![]), Some(Code::Unsupported))?;
    let stale = Instance {
        session: if id.session == 1 { 2 } else { 1 },
        ..id
    };
    issue(
        10,
        stale,
        send("double", vec![Value::Integer(-7)]),
        Some(Code::Stale),
    )?;
    let second =
        issue(11, id, send("double", vec![Value::Integer(-7)]), None)?.ok_or("no second result")?;
    require(second.target == id && second.body == Body::Result(Value::Integer(-14)))?;
    let mut b = [0; sumi_proto::app::control::SIZE];
    let n = Open {
        serial: 12,
        target: id.serial,
        directory: NAME,
        intent: Intent::Quit,
    }
    .encode(&mut b)
    .map_err(err)?;
    let n = exchange(h, &mut b, n)?;
    let a = Answer::decode(&b[..n]).map_err(err)?;
    require(a.serial == 12 && a.instance == id.serial && a.result == Code::Handled)?;

    // Quit acknowledgement can precede exit. Keep the issuer alive so that
    // session teardown cannot account for the disappearance of Meter.
    let until = deadline_after(STARTUP);
    let mut serial = 13;
    while let Some(entry) = issue(serial, AUTO, Body::List(0), None)? {
        require(entry.target == id && entry.body == running.body)?;
        if clock_get() >= until {
            return Err("Meter still running after quit".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        serial += 1;
    }
    issue(serial + 1, id, Body::Describe(0), Some(Code::Stale))?;
    issue(
        serial + 2,
        id,
        send("double", vec![Value::Integer(21)]),
        Some(Code::Stale),
    )?;
    Ok(())
}
/// What `tell` and `security` use, on the test issuer's channel. Only the first
/// request starts an app, which the two programs cannot.
fn library(h: OwnedHandle) -> Result<(), String> {
    use sumi_apps::{Client, Origin, Place, Running, Target, Type};
    let mut buf = vec![0; MAX];
    let start = Message {
        serial: 1,
        target: AUTO,
        body: Body::Send {
            directory: NAME.into(),
            call: Call {
                name: "double".into(),
                arguments: vec![Value::Integer(21)],
            },
        },
    };
    let n = start.encode(&mut buf).map_err(err)?;
    let n = exchange(raw(&h), &mut buf, n)?;
    let first = Message::decode(&buf[..n], 0).map_err(err)?;
    require(first.serial == 1 && first.body == Body::Result(Value::Integer(42)))?;

    let mut desk = Client::after(h, 1);
    let place = Place {
        origin: Origin::Home,
        directory: NAME.into(),
    };
    let meter = Running {
        instance: first.target.serial,
        place: place.clone(),
        background: true,
        ready: true,
    };
    require(desk.running().map_err(err)? == [meter])?;
    let target = Target {
        app: Some(NAME.into()),
        instance: None,
    };
    let methods = desk.describe(&target).map_err(err)?;
    // It declares two more, and registers neither.
    require(matches!(&methods[..], [m] if m.name == "double"
        && m.arguments == [Type::Integer]
        && m.result == Type::Integer
        && m.about == "Double an integer"))?;
    desk.activate(&target).map_err(err)?;
    let second = desk.send(&target, "double", &[Value::Integer(-7)]);
    require(second.map_err(err)? == Some(Value::Integer(-14)))?;
    let rights = desk.rights().map_err(err)?;
    require(rights.iter().any(|r| r.place == place))?;
    desk.reset(&place, Some("geometry")).map_err(err)?;
    desk.quit(&target).map_err(err)?;
    let until = deadline_after(STARTUP);
    while !desk.running().map_err(err)?.is_empty() {
        if clock_get() >= until {
            return Err("Meter still running after quit".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}
/// Fude starts `/bin/tell` in a job of its own. With `issuer`, it can offer it
/// there, as in a Suzuri window. The test issuer knows no offers, so this plays
/// `appd`'s part, with the rules that `appd` has for it.
fn shell(view: Handle, parent: Handle, issuer: bool) -> Result<(), String> {
    use appd::{Owner, tool};
    use std::{
        os::sumi::process::{ChildExt, CommandExt},
        process::{Command, Stdio},
    };
    use sumi_abi::{JOB_NEW_APP, JOB_RIGHTS, JobLimits};
    use sumi_rt::{
        SIG_EXITED, handle_duplicate, job_create, job_kill, process_image, process_info,
    };
    struct Guard(OwnedHandle);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = job_kill(raw(&self.0));
        }
    }
    let until = deadline_after(STARTUP);
    let job = Guard(own(job_create(
        parent,
        &JobLimits {
            frames: 4000,
            kernel_bytes: 12 << 20,
            processes: 6,
            threads: 16,
            max_priority: 16,
            ..JobLimits::UNLIMITED
        },
        JOB_NEW_APP,
    )
    .map_err(err)?));
    let job = raw(&job.0);
    let dup = || handle_duplicate(job, JOB_RIGHTS).map(own).map_err(err);
    let quota = quota_create(64).map_err(err)?;
    let narrow = own(ns::derive(view, &["/bin"], &[], quota, until).map_err(err)?);
    let (local, remote) = channel_create().map_err(err)?;
    let (local, remote) = (own(local), own(remote));
    let mut cmd = Command::new("/bin/fude");
    cmd.args(["-c", "/bin/tell"])
        .current_dir("/")
        .env_clear()
        .env("PATH", "/bin")
        .session(None)
        .terminal(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .handle("ns", narrow)
        .handle("job", dup()?)
        .job(dup()?);
    if issuer {
        cmd.handle("app-issuer", remote);
    }
    let child = cmd.spawn().map_err(|why| format!("Fude spawn {why:?}"))?;
    drop(cmd);
    if issuer {
        let receive = |h: Handle, handles: &mut [Handle]| -> Result<_, String> {
            wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, until).map_err(err)?;
            let mut b = vec![0; MAX];
            let mut info = MsgInfo::default();
            channel_read(h, &mut b, handles, &mut info).map_err(err)?;
            b.truncate(info.bytes as usize);
            Ok((Owner::from(&info.stamp), b, info.handles as usize))
        };
        let info = process_info(job, u64::from(child.id())).map_err(err)?;
        let fude = Owner {
            uid: info.uid,
            pid: info.pid,
            app: info.app,
        };
        let mut ends = [Handle(0); 2];
        let (sender, packet, n) = receive(raw(&local), &mut ends)?;
        let offered = tool::offered(&packet, n).ok_or("no offer")?;
        let [channel, process] = ends.map(own);
        require(sender == fude)?;
        let (tell, packet, n) = receive(raw(&channel), &mut [])?;
        let image = process_image(job, tell.pid).map_err(err)?;
        let window = Instance {
            session: 1,
            serial: 1,
        };
        // An offer of another process than the one that asks gives it nothing.
        for (pid, permitted) in [(offered + 1, false), (offered, true)] {
            let mut all = tool::Connections::default();
            let key = all.add(window, fude, pid, ()).ok_or("no connection")?;
            let mut c = all.take(key).ok_or("no connection")?;
            require(c.permits(tell, image, &packet, n) == permitted)?;
        }
        let asked = Message::decode(&packet, 0).map_err(err)?;
        require(asked.body == Body::List(0))?;
        // Nothing runs, which is no failure.
        let mut b = [0; 64];
        let n = Answer {
            serial: asked.serial,
            instance: 0,
            result: Code::Stale,
        }
        .encode(&mut b)
        .map_err(err)?;
        channel_write(raw(&channel), &b[..n], &[]).map_err(err)?;
        wait_one(raw(&process), SIG_EXITED, until).map_err(err)?;
    }
    wait_one(Handle(child.process()), SIG_EXITED, until).map_err(err)?;
    let output = child.wait_with_output().map_err(err)?;
    let text = String::from_utf8_lossy(&output.stderr);
    let expected = if issuer {
        output.status.success() && output.stdout.is_empty() && text.is_empty()
    } else {
        !output.status.success() && text.contains("tell has no connection to the desktop")
    };
    if !expected {
        return Err(format!(
            "tell in Fude {issuer} {:?} {text:.200}",
            output.status
        ));
    }
    Ok(())
}
pub(super) fn exercise(
    log: Handle,
    view: Handle,
    root: Handle,
    parent: Handle,
    path: &str,
    exe: &str,
) -> Result<(), String> {
    let dir = format!("{path}/{NAME}");
    fs::create_dir(&dir).map_err(err)?;
    fs::create_dir(format!("{dir}/bin")).map_err(err)?;
    let executable = format!("{dir}/bin/meter");
    let spec = format!("{dir}/app.toml");
    let text = super::without_icon()
        .replace("notes", "meter")
        .replace("Notes", "Meter")
        .replace("background = false", "background = true");
    fs::write(
        &spec,
        format!(
            r#"{text}
[actions.double]
description="Double an integer"
arguments=["integer"]
result="integer"
caller="user"
[actions.show]
description="Show progress"
arguments=[]
caller="user"
[actions.ignored]
description="Not registered"
arguments=[]
caller="public"
"#
        ),
    )
    .map_err(err)?;
    fs::write(&executable, fs::read(exe).map_err(err)?).map_err(err)?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).map_err(err)?;
    let (a, b) = channel_create().map_err(err)?;
    let (local, remote) = (own(a), own(b));
    super::editor::tray::exercise(log, view, root, parent).map_err(|e| format!("tray {e}"))?;
    let worker = std::thread::spawn(move || run(raw(&remote)));
    let result = crate::driver::serve(raw(&local), root, view, parent);
    drop(local);
    worker.join().map_err(|_| "action worker failed")??;
    result.map_err(err)?;
    let _ = debug_write(
        log,
        "live private action denied, background quit and stale target passed",
    );
    let (a, b) = channel_create().map_err(err)?;
    let (local, remote) = (own(a), own(b));
    let worker = std::thread::spawn(move || library(remote));
    let result = crate::driver::serve(raw(&local), root, view, parent);
    drop(local);
    worker.join().map_err(|_| "library worker failed")??;
    result.map_err(err)?;
    let _ = debug_write(
        log,
        "listed, described, sent, reset and quit through sumi-apps",
    );
    shell(view, parent, false)?;
    shell(view, parent, true)?;
    let _ = debug_write(log, "only the tell that Fude offered is permitted");
    fs::remove_file(executable).map_err(err)?;
    fs::remove_file(spec).map_err(err)?;
    fs::remove_dir(format!("{dir}/bin")).map_err(err)?;
    fs::remove_dir(dir).map_err(err)?;
    let _ = debug_write(log, "typed exports, cold action and quit passed");
    Ok(())
}
