//! Isolated issuer. Two ordinary processes in separate jobs. Only this
//! issuer owns the folder, scoped window lease and protected display path.
use super::*;
use appd::{
    Owner,
    exchange::{Route, authenticate},
    picker::{SaveAs, browse},
};
use std::{
    os::sumi::{
        handle::OwnedHandle,
        process::{ChildExt, CommandExt},
    },
    process::{Child, Command, Stdio},
};
use sumi_abi::{JOB_NEW_APP, JOB_RIGHTS, JobLimits};
use sumi_exchange::{
    semantics::{Role, Surface},
    transfer::{Format, Gesture, Operation, Payload, Session as Transfers, Slot},
    wire::{
        Message::{self, *},
        channel,
    },
};
use sumi_proto::{
    Stamp,
    window::admission::{Evidence, Purpose},
};
use sumi_rt::{
    SIG_EXITED, channel_create, handle_duplicate, job_create, job_kill, job_list, process_info,
    wait_one,
};
type Check<T> = Result<T, String>;
fn until() -> u64 {
    deadline_after(STARTUP)
}
struct Guard(OwnedHandle);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = job_kill(raw(&self.0));
    }
}
struct Task {
    _guard: Guard,
    child: Child,
    h: OwnedHandle,
    owner: Owner,
    stamp: Option<Stamp>,
}
impl Task {
    fn start(view: Handle, parent: Handle, window: Option<OwnedHandle>) -> Check<Self> {
        Self::launch(view, parent, window, "exchange")
    }
    fn launch(
        view: Handle,
        parent: Handle,
        window: Option<OwnedHandle>,
        channel_name: &str,
    ) -> Check<Self> {
        Self::spawn(view, parent, window, channel_name, false)
    }
    fn spawn(
        view: Handle,
        parent: Handle,
        window: Option<OwnedHandle>,
        channel_name: &str,
        standalone: bool,
    ) -> Check<Self> {
        let component = matches!(channel_name, "bar" | "switcher" | "launcher" | "tray");
        let graphical = (window.is_some() || component)
            && !matches!(channel_name, "watch-owner" | "watch-target");
        let program = if standalone {
            "/boot/bin/sumi-shell"
        } else if graphical {
            "/boot/bin/gallery"
        } else {
            "/boot/bin/windowprobe"
        };
        let limits = JobLimits {
            // The shell's own program gets what `appd` gives it (`start_component`).
            // The gallery holds the code of every test client, three times as much.
            frames: if standalone {
                1024
            } else if graphical {
                2048
            } else {
                512
            },
            kernel_bytes: 3 << 20,
            processes: 1,
            threads: 2,
            max_priority: 16,
            ..JobLimits::UNLIMITED
        };
        let guard = Guard(own(job_create(parent, &limits, JOB_NEW_APP).map_err(err)?));
        let j = raw(&guard.0);
        let narrow =
            own(ns::derive(view, &[], &[], quota_create(64).map_err(err)?, until()).map_err(err)?);
        let (left, right) = channel_create().map_err(err)?;
        let h = own(left);
        let mut c = Command::new(program);
        c.current_dir("/")
            .env_clear()
            .session(None)
            .terminal(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("ns", narrow)
            .handle(channel_name, own(right))
            .job(own(handle_duplicate(j, JOB_RIGHTS).map_err(err)?));
        if standalone {
            c.env("SUMI_TERMINAL", "1");
        }
        if channel_name == "bar" {
            let zone =
                sumi_config::console::load(std::fs::read(sumi_config::console::PATH).map_err(err))
                    .0
                    .timezone;
            c.env("TZ", zone.to_string()).env("USER", "root");
        }
        if let Some(window) = window {
            c.handle(
                if matches!(channel_name, "launcher" | "tray") {
                    "report"
                } else {
                    "window"
                },
                window,
            );
        }
        let child = c.spawn().map_err(|e| format!("spawn {program} {e}"))?;
        let mut pids = [0; 2];
        require(job_list(j, &mut pids).map_err(err)? == 1)?;
        let p = process_info(j, pids[0]).map_err(err)?;
        let owner = Owner {
            uid: p.uid,
            pid: p.pid,
            app: p.app,
        };
        Ok(Self {
            _guard: guard,
            child,
            h,
            owner,
            stamp: None,
        })
    }
    fn send(&self, m: Message) -> Check<()> {
        channel::send(raw(&self.h), &m).map_err(err)
    }
    fn recv(&mut self) -> Check<(Stamp, Message)> {
        let (stamp, m) =
            channel::receive(raw(&self.h), self.stamp, deadline_after(125_000_000_000)).map_err(
                |e| {
                    let _ = wait_one(
                        Handle(self.child.process()),
                        SIG_EXITED,
                        deadline_after(50_000_000),
                    );
                    format!(
                        "receive pid={} {e:?} exit={:?}",
                        self.owner.pid,
                        self.child.try_wait()
                    )
                },
            )?;
        require(Owner::from(&stamp) == self.owner)?;
        self.stamp = Some(stamp);
        Ok((stamp, m))
    }
    fn join(mut self) -> Check<()> {
        wait_one(Handle(self.child.process()), SIG_EXITED, until()).map_err(err)?;
        require(self.child.wait().map_err(err)?.success())
    }
}
mod watch;
pub(super) fn watches(log: Handle, view: Handle, parent: Handle) -> Check<()> {
    watch::exercise(log, view, parent)
}
pub(super) mod tray;
pub(super) struct Shell {
    task: Task,
    lease: Lease,
    route: appd::terminal::Route,
}
impl Shell {
    pub fn launch(view: Handle, parent: Handle, role: appd::terminal::Role) -> Check<Self> {
        use appd::terminal::Role;
        use sumi_proto::window::admission::Component;
        let (name, profile) = match role {
            Role::Launcher => ("launcher", Component::Launcher),
            Role::Panel => ("bar", Component::Panel),
            Role::Sheet => return Err("this check has no Kokoro".into()),
        };
        let task = Task::spawn(view, parent, None, name, true)?;
        let lease =
            Lease::component(view, raw(&task.h), task.owner, profile, until()).map_err(err)?;
        let route = appd::terminal::Route::new(task.owner, role).map_err(err)?;
        Ok(Self { task, lease, route })
    }
    pub fn next(
        &mut self,
        broker: &Broker,
        book: &appd::programs::Book,
        system: (
            &sumi_bundle::catalogue::Entry,
            &sumi_bundle::installation::Record,
        ),
    ) -> Check<(u64, appd::terminal::Selection)> {
        use sumi_rt::{MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read};
        let h = raw(&self.task.h);
        wait_one(
            h,
            SIG_PEER_CLOSED | SIG_READABLE,
            deadline_after(30_000_000_000),
        )
        .map_err(err)?;
        let mut b = [0; 160];
        let mut i = MsgInfo::default();
        channel_read(h, &mut b, &mut [], &mut i).map_err(err)?;
        let (serial, selection) = broker
            .receive_program(
                &mut self.route,
                book,
                Owner::from(&i.stamp),
                &b[..i.bytes as usize],
                &[system],
            )
            .map_err(err)?;
        Ok((serial, selection.map_err(err)?))
    }
    pub fn send(&self, b: &[u8]) -> Check<()> {
        sumi_rt::channel_write(raw(&self.task.h), b, &[]).map_err(err)
    }
    pub fn stop(self) -> Check<()> {
        drop(self.task._guard);
        let mut child = self.task.child;
        wait_one(Handle(child.process()), SIG_EXITED, until()).map_err(err)?;
        let _ = child.wait().map_err(err)?;
        self.lease.release(until()).map_err(err)
    }
}
pub(super) fn launcher(log: Handle, view: Handle, root: Handle, parent: Handle) -> Check<()> {
    use std::os::sumi::handle::IntoRawHandle;
    use sumi_proto::{
        app::control::{Answer, ResultCode},
        window::admission::Component,
    };
    use sumi_rt::{MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write};
    let (a, b) = channel_create().map_err(err)?;
    let (local, remote) = (own(a), own(b));
    let worker = std::thread::spawn(move || -> Check<()> {
        let receive = |h: Handle| -> Check<(Stamp, Vec<u8>)> {
            let mut buf = vec![0; 64];
            wait_one(
                h,
                SIG_READABLE | SIG_PEER_CLOSED,
                deadline_after(25_000_000_000),
            )
            .map_err(err)?;
            let mut info = MsgInfo::default();
            channel_read(h, &mut buf, &mut [], &mut info).map_err(err)?;
            buf.truncate(info.bytes as usize);
            Ok((info.stamp, buf))
        };
        let mut instance = None;
        for serial in 1u64..=2 {
            let (a, b) = channel_create().map_err(err)?;
            let (report, tx) = (own(a), own(b));
            let mut t = Task::launch(view, parent, Some(tx), "launcher")?;
            let lease = Lease::component(view, raw(&t.h), t.owner, Component::Launcher, until())
                .map_err(err)?;
            let endpoint = t.h;
            let owner = t.owner;
            let mut bind = b"SL01".to_vec();
            bind.extend(serial.to_le_bytes());
            bind.extend(owner.pid.to_le_bytes());
            bind.extend(owner.app.to_le_bytes());
            channel_write(raw(&remote), &bind, &[raw(&endpoint)]).map_err(err)?;
            let _ = endpoint.into_raw_handle();
            let (_, reply) = receive(raw(&remote))?;
            require(Answer::decode(&reply).map_err(err)?.result == ResultCode::Reset)?;
            let sequence: &[(u8, &str)] = if serial == 1 {
                &[
                    (1, "launcher bound"),
                    (2, "programs visible"),
                    (3, "programs filtered"),
                    (4, "launcher cold launch handled"),
                    (2, "programs reopened"),
                ]
            } else {
                &[
                    (1, "replacement launcher bound"),
                    (2, "replacement programs visible"),
                    (3, "programs filtered again"),
                    (4, "launcher Reopen handled"),
                ]
            };
            for &(tag, label) in sequence {
                loop {
                    let (stamp, data) = receive(raw(&report)).map_err(|why| {
                        // It has no error output, so its exit status is all it
                        // leaves: 1 is an error, 101 a panic or no memory.
                        let _ = wait_one(
                            Handle(t.child.process()),
                            SIG_EXITED,
                            deadline_after(50_000_000),
                        );
                        format!(
                            "{label} {why} pid={} exit={:?}",
                            owner.pid,
                            t.child.try_wait()
                        )
                    })?;
                    require(Owner::from(&stamp) == owner)?;
                    if data.len() == 1 && (data[0] == 2 || data[0] == 3) && data[0] < tag {
                        continue;
                    }
                    if tag == 4 {
                        let reply = Answer::decode(&data).map_err(err)?;
                        if reply.result != ResultCode::Handled {
                            return Err(format!("launcher refused {reply:?}"));
                        }
                        require(instance.is_none_or(|old| old == reply.instance))?;
                        instance = Some(reply.instance);
                    } else {
                        require(data == [tag])?;
                    }
                    let _ = debug_write(log, label);
                    let usage = sumi_rt::job_usage(raw(&t._guard.0)).map_err(err)?;
                    let _ = debug_format(
                        log,
                        format_args!("launcher pid={} frames={}", owner.pid, usage.frames),
                    );
                    break;
                }
            }
            drop(t._guard);
            let mut child = t.child;
            wait_one(Handle(child.process()), SIG_EXITED, until()).map_err(err)?;
            let _ = child.wait().map_err(err)?;
            lease.release(until()).map_err(err)?;
        }
        Ok(())
    });
    let result = crate::driver::serve(raw(&local), root, view, parent);
    drop(local);
    let result = result.map_err(err);
    worker
        .join()
        .map_err(|_| "launcher issuer panicked".to_string())?
        // The broker's own error can be the reason.
        .map_err(|why| format!("{why}, broker {result:?}"))?;
    result
}

pub(super) fn components(view: Handle, parent: Handle) -> Check<()> {
    use sumi_proto::window::admission::Component;
    let mut previous = None;
    for _ in 0..3 {
        let task = Task::launch(view, parent, None, "component")?;
        let lease = Lease::component(view, raw(&task.h), task.owner, Component::Panel, until())
            .map_err(err)?;
        require(lease.scope(0, until()).is_err())?;
        require(previous != Some(lease.identity()))?;
        previous = Some(lease.identity());
        task.join()?;
        lease.release(until()).map_err(err)?;
    }
    Ok(())
}
fn start_panel(view: Handle, parent: Handle) -> Check<(Task, Lease)> {
    use sumi_proto::window::admission::Component;
    let task = Task::launch(view, parent, None, "bar")?;
    let lease =
        Lease::component(view, raw(&task.h), task.owner, Component::Panel, until()).map_err(err)?;
    Ok((task, lease))
}
fn stop_component((mut t, lease): (Task, Lease)) -> Check<()> {
    job_kill(raw(&t._guard.0)).map_err(err)?;
    wait_one(Handle(t.child.process()), SIG_EXITED, until()).map_err(err)?;
    let _ = t.child.wait().map_err(err)?;
    lease.release(until()).map_err(err)?;
    Ok(())
}
/// The next report of the test bar. `None`: it has sent no other yet.
fn panel_report(t: &mut Task) -> Check<Option<[u8; 4]>> {
    use sumi_rt::{Error, MsgInfo, channel_read};
    let mut info = MsgInfo::default();
    let mut data = [0; 4];
    match channel_read(raw(&t.h), &mut data, &mut [], &mut info) {
        Ok(()) => {}
        Err(Error::ShouldWait) => return Ok(None),
        Err(why) => {
            let _ = wait_one(
                Handle(t.child.process()),
                SIG_EXITED,
                deadline_after(50_000_000),
            );
            return Err(format!(
                "the test bar ended: pid={} {why:?} exit={:?}",
                t.owner.pid,
                t.child.try_wait()
            ));
        }
    }
    require(info.bytes == 4 && Owner::from(&info.stamp) == t.owner)?;
    Ok(Some(data))
}
fn expect_panel(log: Handle, t: &mut Task, expected: [u8; 4], msg: &str) -> Check<()> {
    use sumi_rt::{SIG_PEER_CLOSED, SIG_READABLE};
    let deadline = deadline_after(125_000_000_000);
    loop {
        wait_one(raw(&t.h), SIG_READABLE | SIG_PEER_CLOSED, deadline).map_err(err)?;
        let Some(data) = panel_report(t)? else {
            continue;
        };
        let usage = sumi_rt::job_usage(raw(&t._guard.0)).map_err(err)?;
        let _ = debug_format(
            log,
            format_args!(
                "bar pid={} state={data:?} frames={}",
                t.owner.pid, usage.frames
            ),
        );
        if data == expected {
            let _ = debug_write(log, msg);
            return Ok(());
        }
        if clock_get() >= deadline {
            return Err("bar state timeout".into());
        }
    }
}
/// The bar for the gallery and the sheet. It reports every picture, and it ends
/// if nobody reads that. So whoever waits while it runs has to `drain` it.
pub(super) struct Panel(Task, Lease);
impl Panel {
    pub fn start(log: Handle, view: Handle, parent: Handle) -> Check<Self> {
        let (mut task, lease) = start_panel(view, parent)?;
        expect_panel(log, &mut task, [1, 0, 0, 0], "gallery panel ready")?;
        Ok(Self(task, lease))
    }
    /// One packet in `port` when there is a report or the bar has ended.
    pub fn watch(&self, port: Handle, key: u64) -> Check<()> {
        use sumi_rt::{SIG_PEER_CLOSED, SIG_READABLE, wait_async};
        wait_async(raw(&self.0.h), SIG_READABLE | SIG_PEER_CLOSED, port, key).map_err(err)
    }
    /// Reads all reports that are there. An error if the bar has ended.
    pub fn drain(&mut self) -> Check<()> {
        while panel_report(&mut self.0)?.is_some() {}
        Ok(())
    }
    pub fn stop(self) -> Check<()> {
        stop_component((self.0, self.1))
    }
}

// The fixture can observe completed frames, never render a client's
// content. Require each report from the exact process just launched.
pub(super) fn bar(log: Handle, view: Handle, parent: Handle) -> Check<()> {
    use sumi_proto::window::admission::Component;
    use sumi_rt::{MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read};
    let start = || start_panel(view, parent);
    let stop = stop_component;
    let expect = |t: &mut Task, expected, msg: &str| expect_panel(log, t, expected, msg);
    let mut first = start()?;
    expect(&mut first.0, [1, 0, 0, 0], "bar ready on empty desktop")?;
    expect(&mut first.0, [1, 1, 1, 0], "bar observed first application")?;
    stop(first)?;
    let mut next = start()?;
    expect(
        &mut next.0,
        [1, 1, 1, 0],
        "bar replaced with application intact",
    )?;
    let switcher = || -> Check<(Task, Lease)> {
        let task = Task::launch(view, parent, None, "switcher")?;
        let lease = Lease::component(view, raw(&task.h), task.owner, Component::Switcher, until())
            .map_err(err)?;
        Ok((task, lease))
    };
    let receive = |t: &Task, kind: u8| -> Check<u64> {
        let h = raw(&t.h);
        let deadline = deadline_after(30_000_000_000);
        loop {
            wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline).map_err(err)?;
            let mut info = MsgInfo::default();
            let mut data = [0; 9];
            channel_read(h, &mut data, &mut [], &mut info).map_err(err)?;
            require(info.bytes == 9 && Owner::from(&info.stamp) == t.owner)?;
            let id = u64::from_le_bytes(data[1..].try_into().unwrap());
            if kind == 3 && data[0] == 2 && clock_get() < deadline {
                continue;
            }
            require(data[0] == kind && (id == 0) == (kind == 1))?;
            return Ok(id);
        }
    };
    let old = switcher()?;
    receive(&old.0, 1)?;
    let _ = debug_write(log, "switcher registered");
    expect(&mut next.0, [1, 2, 1, 0], "two live window buttons")?;
    let preview = receive(&old.0, 2)?;
    let _ = debug_write(log, "switcher preview shown");
    stop(old)?;
    let new = switcher()?;
    receive(&new.0, 1)?;
    let _ = debug_write(log, "switcher replaced while cycling");
    // Leave the bottom edge unclaimed until the next preview. The runner
    // waits for the snapped client's full-height frame before cycling.
    stop(next)?;
    require(receive(&new.0, 2)? == preview)?;
    let _ = debug_write(log, "switcher repeated preview");
    require(receive(&new.0, 3)? == preview)?;
    let _ = debug_write(log, "switcher activated preview on modifier release");
    stop(new)?;
    let mut next = start()?;
    expect(
        &mut next.0,
        [1, 2, 1, 0],
        "bar rebound with active application",
    )?;
    expect(
        &mut next.0,
        [1, 1, 1, 0],
        "one live window button after switch",
    )?;
    expect(&mut next.0, [2, 0, 0, 0], "bar switched to second desktop")?;
    expect(&mut next.0, [1, 1, 1, 0], "bar restored first desktop")?;
    expect(&mut next.0, [1, 1, 0, 1], "bar minimized active window")?;
    expect(&mut next.0, [1, 1, 1, 0], "bar reactivated window")?;
    expect(&mut next.0, [1, 0, 0, 0], "bar observed polite close")?;
    stop(next)?;
    let _ = debug_write(log, "bar jobs retired");
    Ok(())
}

fn invoke(reader: &mut Task, route: &mut Route, app: &Task, lease: &Lease) -> Check<()> {
    let active = || {
        lease
            .exchange(
                Evidence {
                    purpose: Purpose::Active,
                    epoch: 0,
                    serial: 0,
                },
                until(),
            )
            .map_err(err)
    };
    let (s, m) = reader.recv()?;
    require(m == Inspect && route.inspect(&s).is_err())?;
    reader.send(Denied)?;
    route.update(true, true, false);
    let (s, m) = reader.recv()?;
    require(m == Inspect)?;
    active()?;
    reader.send(Publish(route.inspect(&s).map_err(err)?.clone()))?;
    let (s, Invoke(q)) = reader.recv()? else {
        return Err("missing invoke".into());
    };
    require(route.invoke(&s, q).is_err())?;
    reader.send(Denied)?;
    route.update(true, false, true);
    let (s, m) = reader.recv()?;
    require(m == Inspect && route.inspect(&s).is_err())?;
    reader.send(Denied)?;
    let (s, Invoke(q)) = reader.recv()? else {
        return Err("missing approved action".into());
    };
    active()?;
    let action = route.invoke(&s, q).map_err(err)?;
    route.update(false, false, false);
    app.send(Perform(action))
}
pub(super) fn exercise(log: Handle, view: Handle, parent: Handle) -> Check<()> {
    let session = clock_get().max(1);
    let path = format!("{}/editor-{session}", appd::policy::store::DIRECTORY);
    fs::create_dir(&path).map_err(err)?;
    let folder = || -> Check<_> {
        Ok(own(ns::open(
            view,
            &path,
            sumi_proto::dir::DIRECTORY,
            until(),
        )
        .map_err(err)?
        .0))
    };
    let original = format!("{path}/Draft.txt");
    let result = format!("{path}/Copy.txt");
    fs::write(&original, b"Sumi").map_err(err)?;
    let (mut lease, endpoint) = Lease::reserve(view, until()).map_err(err)?;
    let mut editor = Task::start(view, parent, Some(endpoint))?;
    lease.bind(editor.owner, until()).map_err(err)?;
    lease.scope(0, until()).map_err(err)?;
    editor.send(Start(session))?;
    let (generation, window) = lease.identity();
    let surface = Surface {
        session,
        generation,
        window,
    };
    let mut clipboard = Transfers::new(session, editor.owner.uid).map_err(err)?;
    let mut offer = None;
    let mut pending = None;
    let mut saved = None;
    let mut reader = None;
    let mut authorised = false;
    let mut synthetic = false;
    let mut finished = false;
    let mut revision = 0;
    let mut last_text = None;
    let mut last_focus = None;
    loop {
        let (stamp, m) = editor.recv()?;
        let sender = authenticate(session, editor.owner, &stamp).map_err(err)?;
        match m {
            Publish(s) => {
                // It stays the same if only the focus moved.
                require(s.surface == surface && s.revision >= revision)?;
                revision = s.revision;
                let field = s
                    .nodes
                    .iter()
                    .find(|n| n.role == Role::Field)
                    .ok_or("no field")?;
                let text = field.value.as_deref().ok_or("missing value")?;
                let focus = s.nodes.iter().find(|n| n.focused).map(|n| n.id);
                if focus != last_focus {
                    last_focus = focus;
                    if s.nodes.iter().any(|n| n.focused && n.label == "Open") {
                        let _ = debug_write(log, "editor tab focused Open");
                    }
                    if field.focused {
                        let _ = debug_write(log, "editor field focused");
                    }
                }
                if last_text.as_deref() != Some(text) {
                    last_text = Some(text.to_owned());
                    let _ =
                        debug_format(log, format_args!("editor published {} bytes", text.len()));
                }
                if !finished
                    && !synthetic
                    && saved.as_ref().is_some_and(|body: &String| body != text)
                    && s.nodes
                        .iter()
                        .any(|n| n.role == Role::Button && n.label == "Save" && n.enabled)
                {
                    let mut assist = Task::start(view, parent, None)?;
                    let mut route = Route::new(surface, editor.owner, assist.owner).map_err(err)?;
                    route.update(true, false, true);
                    route.publish(&stamp, s).map_err(err)?;
                    // Revoke inspection until it is expressly granted. The first call
                    // is denied even though an up-to-date snapshot exists.
                    assist.send(Start(session))?;
                    invoke(&mut assist, &mut route, &editor, &lease)?;
                    reader = Some(assist);
                    synthetic = true;
                    authorised = true;
                    let _ = debug_write(log, "scoped reader invoked Save without input access");
                }
            }
            Ready => {
                let _ = debug_write(log, "editor ready");
            }
            Input(q) => {
                lease
                    .exchange(q, until())
                    .map_err(|e| format!("evidence {:?} {e:?}", q.purpose))?;
                match q.purpose {
                    Purpose::Open => {
                        if let Some((f, name)) =
                            browse(view, raw(&folder()?), "org.sumi.editor").map_err(err)?
                        {
                            require(name == "Draft.txt")?;
                            let bytes =
                                sumi_rt::file::read_all(raw(&f), 4096, until()).map_err(err)?;
                            let text = String::from_utf8(bytes).map_err(err)?;
                            if text.chars().any(char::is_control) {
                                editor.send(Denied)?
                            } else {
                                editor.send(Document(text))?
                            }
                        } else {
                            editor.send(Cancelled)?
                        }
                    }
                    Purpose::SaveAs => authorised = true,
                    Purpose::Copy | Purpose::Cut => {
                        let o = clipboard
                            .offer(sender, Slot::Clipboard, vec![Format::Text], false)
                            .map_err(err)?;
                        offer = Some(o);
                        editor.send(Offered(o.serial))?;
                        let _ = debug_write(log, "editor offered text lazily");
                    }
                    Purpose::Paste => {
                        require(lease.exchange(q, until()).is_err())?;
                        clipboard
                            .gesture(sender, Gesture::Paste, clock_get())
                            .map_err(err)?;
                        let t = clipboard
                            .request(
                                sender,
                                offer.ok_or("no offer")?,
                                Format::Text,
                                Operation::Copy,
                                clock_get(),
                            )
                            .map_err(err)?;
                        require(clipboard.fetch(t).map_err(err)?.0 == sender)?;
                        pending = Some(t);
                        editor.send(Fetch(t.serial))?;
                    }
                    _ => editor.send(Denied)?,
                }
            }
            Data(serial, data) => {
                let t = pending.ok_or("no fetch")?;
                require(t.serial == serial)?;
                let delivery = clipboard
                    .deliver(
                        sender,
                        t,
                        Payload::<()>::Bytes(data.into_bytes()),
                        clock_get(),
                    )
                    .map_err(err)?;
                require(delivery.destination == sender)?;
                let Payload::Bytes(bytes) = delivery.payload else {
                    return Err("wrong type".into());
                };
                editor.send(Insert(serial, String::from_utf8(bytes).map_err(err)?))?;
            }
            Accepted(serial) => {
                let t = pending.take().ok_or("no delivery")?;
                require(t.serial == serial)?;
                clipboard
                    .finish(sender, t, true, clock_get())
                    .map_err(err)?;
                let _ = debug_write(log, "editor pasted and refused replay");
            }
            Save(text) if authorised => {
                authorised = false;
                require(text.len() <= 4096)?;
                let Some(mut tx) =
                    SaveAs::begin(view, folder()?, "org.sumi.editor", "Copy.txt", text.len())
                        .map_err(err)?
                else {
                    editor.send(Cancelled)?;
                    continue;
                };
                tx.write(text.as_bytes()).map_err(err)?;
                tx.commit().map_err(err)?;
                require(fs::read_to_string(&result).map_err(err)? == text)?;
                saved = Some(text);
                editor.send(Saved)?;
                if !synthetic {
                    let _ = debug_write(log, "keyboard save verified on Kura");
                }
            }
            Applied if synthetic => {
                let mut r = reader.take().ok_or("reader missing")?;
                r.send(Applied)?;
                require(r.recv()?.1 == End)?;
                r.join()?;
                finished = true;
                let _ = debug_write(log, "semantic save verified on Kura");
            }
            End => break,
            _ => return Err("unexpected exchange packet".into()),
        }
    }
    editor.join()?;
    clipboard.logout();
    lease.release(until()).map_err(err)?;
    require(
        finished
            && fs::read(&result).map_err(err)? == b"ink."
            && fs::read(&original).map_err(err)? == b"Sumi",
    )?;
    for f in [original, result] {
        fs::remove_file(f).map_err(err)?
    }
    fs::remove_dir(path).map_err(err)?;
    let _ = debug_write(log, "editor and reader jobs drained");
    Ok(())
}
