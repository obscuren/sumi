use super::*;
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
/// Exercise the real shell in two fresh jobs with empty file views.
/// Only one receives the private issuer, even though both have the same uid.
fn shell(
    log: Handle,
    view: Handle,
    root: Handle,
    parent: Handle,
    authorized: bool,
) -> Result<(), String> {
    use std::{
        os::sumi::process::CommandExt,
        process::{Command, Stdio},
    };
    use sumi_abi::{JOB_NEW_APP, JobLimits};
    use sumi_rt::job_create;
    let job = own(job_create(
        parent,
        &JobLimits {
            frames: 1200,
            kernel_bytes: 4 << 20,
            processes: 1,
            threads: 5,
            max_priority: 16,
            ..JobLimits::UNLIMITED
        },
        JOB_NEW_APP,
    )
    .map_err(err)?);
    let narrow = own(ns::derive(
        view,
        &[],
        &[],
        quota_create(64).map_err(err)?,
        deadline_after(STARTUP),
    )
    .map_err(err)?);
    let mut cmd = Command::new("/bin/fude");
    let script = if authorized {
        "app send Meter double 21 && app list --running && app actions Meter && app activate Meter && app send Meter double -7 && app permissions && app reset Meter geometry && app quit Meter"
    } else {
        "app list --running"
    };
    cmd.args(["-c", script])
        .current_dir("/")
        .env_clear()
        .session(None)
        .terminal(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .handle("ns", narrow)
        .job(job);
    let mut issuer = None;
    if authorized {
        let (a, b) = channel_create().map_err(err)?;
        issuer = Some(own(a));
        cmd.handle("app-issuer", own(b));
    }
    let child = cmd.spawn().map_err(|why| format!("Fude spawn {why:?}"))?;
    drop(cmd);
    let result = issuer.map(|local| crate::driver::serve(raw(&local), root, view, parent));
    let output = child.wait_with_output().map_err(err)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if authorized {
        if !output.status.success()
            || !stdout.lines().any(|s| s == "42")
            || !stdout.lines().any(|s| s == "-14")
            || !stdout.contains("Meter.app background ready")
            || !stdout.contains("Double an integer")
            || stdout.contains("ignored")
            || !stdout.contains("home Meter.app allowed=")
        {
            return Err(format!(
                "authorised Fude {:?} {stdout:.200} {stderr:.150}",
                output.status
            ));
        }
        result.unwrap().map_err(err)?;
        let _ = debug_write(log, "Fude app commands and background discovery passed");
    } else if output.status.success() || !stderr.contains("no authorised desktop session") {
        return Err(format!("unbound Fude {:?} {stderr:.150}", output.status));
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
    shell(log, view, root, parent, false)?;
    shell(log, view, root, parent, true)?;
    fs::remove_file(executable).map_err(err)?;
    fs::remove_file(spec).map_err(err)?;
    fs::remove_dir(format!("{dir}/bin")).map_err(err)?;
    fs::remove_dir(dir).map_err(err)?;
    let _ = debug_write(log, "typed exports, cold action and quit passed");
    Ok(())
}
