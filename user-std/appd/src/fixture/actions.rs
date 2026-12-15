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
    let issue = |serial, target, body, expected| -> Result<Option<Message>, String> {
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
            if a.serial != serial || Some(a.result) != expected {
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
                    background: false,
                    ready: true,
                },
    )?;
    let desc = issue(5, id, Body::Describe(0), None)?.ok_or("not discovered")?;
    require(
        desc.target == id
            && matches!(desc.body,Body::Description{method,label} if method.name=="double"&&label=="Double an integer"),
    )?;
    issue(6, id, Body::Describe(1), Some(Code::Unsupported))?;
    issue(7, id, send("ignored", vec![]), Some(Code::Unsupported))?;
    let stale = Instance {
        session: if id.session == 1 { 2 } else { 1 },
        ..id
    };
    issue(
        8,
        stale,
        send("double", vec![Value::Integer(-7)]),
        Some(Code::Stale),
    )?;
    let second =
        issue(9, id, send("double", vec![Value::Integer(-7)]), None)?.ok_or("no second result")?;
    require(second.target == id && second.body == Body::Result(Value::Integer(-14)))?;
    let mut b = [0; sumi_proto::app::control::SIZE];
    let n = Open {
        serial: 10,
        target: id.serial,
        directory: NAME,
        intent: Intent::Quit,
    }
    .encode(&mut b)
    .map_err(err)?;
    let n = exchange(h, &mut b, n)?;
    let a = Answer::decode(&b[..n]).map_err(err)?;
    require(a.serial == 10 && a.instance == id.serial && a.result == Code::Handled)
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
    let text = include_str!("../../../sumi-bundle/fixtures/Notes.app/app.toml")
        .replace("notes", "meter")
        .replace("Notes", "Meter");
    fs::write(
        &spec,
        format!(
            r#"{text}
[actions.double]
description="Double an integer"
arguments=["integer"]
result="integer"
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
    let worker = std::thread::spawn(move || run(raw(&remote)));
    let result = crate::driver::serve(raw(&local), root, view, parent);
    drop(local);
    worker.join().map_err(|_| "action worker failed")??;
    result.map_err(err)?;
    fs::remove_file(executable).map_err(err)?;
    fs::remove_file(spec).map_err(err)?;
    fs::remove_dir(format!("{dir}/bin")).map_err(err)?;
    fs::remove_dir(dir).map_err(err)?;
    let _ = debug_write(log, "typed exports, cold action and quit passed");
    Ok(())
}
