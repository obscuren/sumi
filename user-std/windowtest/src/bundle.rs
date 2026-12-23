//! SAB conformance client using only the public lifecycle API.
mod ending;
use sumi_app::{Delegate, Dispatcher, Event, Launch, activation::Connection};
use sumi_proto::app::{Intent, Reply};
use sumi_rt::{Error, deadline_after};
#[derive(Default)]
struct Log(Vec<Intent>);
impl Delegate<()> for Log {
    fn will_finish_launching(&mut self, c: Launch) {
        self.0.push(c.reason)
    }
    fn did_finish_launching(&mut self, c: Launch) {
        self.0.push(c.reason)
    }
    fn ready(&mut self) {
        self.0.push(Intent::Reopen)
    }
}
fn check(ok: bool) -> Result<(), Error> {
    if ok { Ok(()) } else { Err(Error::Invalid) }
}
fn optional(w: &mut sumi_window::Window, c: &Connection, until: u64) -> Result<(), Error> {
    use sumi_proto::{
        app::{consent as bits, control::ResultCode},
        window::desktop::*,
    };
    check(w.observe(LIST, GEOMETRY, 0, 0) == Err(sumi_proto::UNAVAILABLE))?;
    let mut f = w.frame().ok_or(Error::Invalid)?;
    f.pixels().fill(0xff425876);
    f.commit().map_err(|_| Error::Invalid)?;
    let gesture = loop {
        if let sumi_window::Event::Gesture(g) = w.wait().map_err(|_| Error::Invalid)? {
            break g;
        }
    };
    // A real Open gesture can start a different ordinary bundle. The
    // broker must report its target's reply and reject reuse of the proof.
    for expected in [ResultCode::Handled, ResultCode::Denied] {
        let open = c.open_application(gesture.clone(), "Notes.app")?;
        sumi_rt::wait_one(
            open.handle(),
            sumi_rt::SIG_READABLE | sumi_rt::SIG_PEER_CLOSED,
            until,
        )?;
        let answer = open.finish()?;
        check(answer.result == expected)?;
        check((answer.instance != 0) == (expected == ResultCode::Handled))?;
    }
    let gesture = loop {
        if let sumi_window::Event::Gesture(g) = w.wait().map_err(|_| Error::Invalid)? {
            break g;
        }
    };
    let ask = |rights| -> Result<ResultCode, Error> {
        let r = c.request_access(gesture.clone(), rights)?;
        sumi_rt::wait_one(
            r.handle(),
            sumi_rt::SIG_READABLE | sumi_rt::SIG_PEER_CLOSED,
            until,
        )?;
        r.finish()
    };
    check(ask(bits::OVERLAY)? == ResultCode::Denied)?;
    check(ask(bits::GEOMETRY)? == ResultCode::Handled)?;
    check(ask(bits::GEOMETRY)? == ResultCode::Denied)?;
    // The consent reply can arrive before windowd has resumed the seat.
    // Retry only the read-only query within the original launch deadline.
    loop {
        match w.observe(LIST, GEOMETRY, 0, 0) {
            Ok(()) => break,
            Err(sumi_proto::UNAVAILABLE) if sumi_rt::clock_get() < until => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => return Err(Error::Invalid),
        }
    }
    check(w.observe(LIST, GEOMETRY | TITLES, 0, 0) == Err(sumi_proto::UNAVAILABLE))
}
fn actions(mut c: Connection, start: Launch, until: u64) -> Result<(), Error> {
    use sumi_app::activation::actions::*;
    let mut d = Dispatcher::<()>::new(start);
    while d.poll().is_some() {}
    c.register_actions(
        &d,
        Intent::Quit.bit() | Intent::Reopen.bit(),
        vec![
            Method {
                name: "double".into(),
                arguments: vec![Type::Integer],
                result: Type::Integer,
                policy: Caller::User,
            },
            Method {
                name: "new-document".into(),
                arguments: vec![],
                result: Type::Unit,
                policy: Caller::Private,
            },
        ],
    )?;
    let mut count = 0;
    loop {
        let w = c.receive(until)?;
        match w.intent {
            Intent::Quit if count == 2 => return c.complete(w.request, Reply::Handled),
            Intent::Reopen => {
                c.complete(w.request, Reply::Handled)?;
                continue;
            }
            Intent::Action if count < 2 => count += 1,
            _ => return Err(Error::Invalid),
        }
        let a = c.invocation(w, until)?;
        check(a.caller == Caller::User && a.call.name == "double" && a.document.is_none())?;
        let [Value::Integer(x)] = a.call.arguments.as_slice() else {
            return Err(Error::Invalid);
        };
        check(
            c.complete_action(a.request, Value::Boolean(false), None)
                .is_err(),
        )?;
        c.complete_action(
            a.request,
            Value::Integer(x.checked_mul(2).ok_or(Error::Invalid)?),
            None,
        )?;
    }
}
fn tray(mut c: Connection, start: Launch) -> Result<(), Error> {
    use sumi_app::activation::tray::Item;
    let mut d = Dispatcher::<()>::new(start);
    while d.poll().is_some() {}
    use sumi_app::activation::{actions::*, tray::Notice};
    c.register_actions(
        &d,
        Intent::Login.bit() | Intent::Reopen.bit() | Intent::Quit.bit(),
        vec![Method {
            name: "show".into(),
            arguments: vec![],
            result: Type::Unit,
            policy: Caller::User,
        }],
    )?;
    for expected in [Intent::Login, Intent::Reopen, Intent::Action, Intent::Quit] {
        let deadline = deadline_after(35_000_000_000);
        let work = c.receive(deadline)?;
        if expected == Intent::Action {
            let a = c.invocation(work, deadline)?;
            check(a.call.name == "show" && a.call.arguments.is_empty() && a.document.is_none())?;
            c.complete_action(a.request, Value::Unit, None)?;
            c.publish_tray_item(
                Item {
                    key: 1,
                    label: "Meter opened".into(),
                    icon: [
                        0, 0x1f8, 0x204, 0x402, 0x801, 0x811, 0x821, 0x861, 0x402, 0x204, 0x1f8, 0,
                    ],
                },
                deadline,
            )?;
            continue;
        }
        check(work.intent == expected && work.transfer.is_none())?;
        if expected != Intent::Quit {
            let updated = expected == Intent::Reopen;
            c.publish_tray_item(
                Item {
                    key: 1,
                    label: if updated { "Meter running" } else { "Meter" }.into(),
                    icon: [
                        0,
                        0x1f8,
                        0x204,
                        0x402,
                        0x801,
                        if updated { 0x811 } else { 0x901 },
                        if updated { 0x821 } else { 0x881 },
                        0x861,
                        0x402,
                        0x204,
                        0x1f8,
                        0,
                    ],
                },
                deadline,
            )?;
            if expected == Intent::Login {
                check(c.stay_after_last_window(&mut d, 2, deadline).is_err())?;
                c.stay_after_last_window(&mut d, 1, deadline)?;
            }
        }
        c.complete(work.request, Reply::Handled)?;
        if expected == Intent::Reopen {
            let mut item = Notice {
                key: 3,
                title: "Copy ready".into(),
                detail: "Sample complete".into(),
                progress: Some(40),
                seconds: 20,
                action: Some("ignored".into()),
            };
            check(c.post_notice(item.clone(), deadline).is_err())?;
            item.action = Some("show".into());
            c.post_notice(item.clone(), deadline)?;
            item.progress = Some(100);
            c.post_notice(item, deadline)?;
        }
    }
    Ok(())
}
// The first two launches precede reboot. Only the third launch receives
// the extra Reopen before live permission reset.
fn remembered_document() -> Result<(), Error> {
    use std::fs;
    use sumi::document::{Document, selected::Files};
    const PATH: &str = "/data/remembered.txt";
    const TOKEN: &str = "/data/bookmark";
    let mut files = Files::default();
    if !std::path::Path::new(TOKEN)
        .try_exists()
        .map_err(|_| Error::Invalid)?
    {
        fs::write(PATH, b"remembered").map_err(|_| Error::Invalid)?;
        let file = Files::file("remembered.txt").map_err(|_| Error::Invalid)?;
        let doc = Document::open(&mut files, file).map_err(|_| Error::Invalid)?;
        fs::write(TOKEN, doc.bookmark().map_err(|_| Error::Invalid)?)
            .map_err(|_| Error::Invalid)?;
    }
    Ok(())
}
fn reject_replacement() -> Result<(), Error> {
    use std::fs;
    use sumi::document::{Document, Error::Stale, selected::Files};
    let mut files = Files::default();
    let token = fs::read("/data/bookmark").map_err(|_| Error::Invalid)?;
    let handle = files.restore(&token).map_err(|_| Error::Invalid)?;
    let path = "/data/remembered.txt";
    fs::rename(path, "/data/old.txt").map_err(|_| Error::Invalid)?;
    // Equal bytes and a different object, with the old object still live.
    fs::write(path, b"remembered").map_err(|_| Error::Invalid)?;
    check(matches!(Document::open(&mut files, handle), Err(Stale)))?;
    check(matches!(files.restore(&token), Err(Stale)))?;
    check(fs::read(path).map_err(|_| Error::Invalid)? == b"remembered")
}

pub fn run() -> Result<(), Error> {
    use std::os::sumi::startup;
    let mut names = startup::names();
    names.sort();
    check(startup::terminal_marks() == 0)?;
    let endpoint = startup::take("application").ok_or(Error::Invalid)?;
    let until = deadline_after(8_000_000_000);
    let (mut c, start) = Connection::start(endpoint, 0, until)?;
    use std::fs;
    check(fs::read("/boot/bin/windowprobe").is_err())?;
    for path in [
        "/var/private/appd",
        "/home",
        "/sys",
        "/dev",
        "/admin",
        "/applications",
        "/svc",
        "/etc",
    ] {
        check(fs::read_dir(path).is_err())?;
    }
    // A denied directory listing alone does not establish that known
    // device names are absent from this application view.
    for path in ["/dev/blk0", "/dev/kbd0", "/dev/mouse0"] {
        check(fs::File::open(path).is_err())?;
    }
    let exe = std::env::args().next().ok_or(Error::Invalid)?;
    if exe.starts_with("bin/") {
        check(
            fs::read_dir("/tmp")
                .map_err(|_| Error::Invalid)?
                .next()
                .is_none(),
        )?;
        fs::write("/tmp/this-run", b"ephemeral").map_err(|_| Error::Invalid)?;
        check(fs::read("/data/../policy").is_err())?;
        let path = "/data/identity";
        if let Ok(previous) = fs::read(path) {
            check(previous == exe.as_bytes())?
        }
        fs::write(path, exe.as_bytes()).map_err(|_| Error::Invalid)?;
        if exe == "bin/snow" {
            remembered_document()?;
        }
        if exe == "bin/notes" {
            check(fs::read("/resources/icon").map_err(|_| Error::Invalid)? == b"original")?;
            check(
                fs::write("/resources/icon", b"bad").is_err()
                    && fs::remove_file("/resources/icon").is_err()
                    && fs::create_dir("/resources/new").is_err(),
            )?;
        } else {
            check(fs::read_dir("/resources").is_err())?;
        }
    } else {
        check(fs::read_dir("/tmp").is_err() && fs::read_dir("/data").is_err())?;
    }
    if matches!(exe.as_str(), "bin/writer" | "bin/helper") {
        return ending::run(c, start, exe == "bin/writer");
    }
    if exe == "bin/meter" && start.reason == Intent::Login {
        check(names == ["application", "ctl", "ns"])?;
        return tray(c, start);
    }
    if start.reason == Intent::Action {
        return actions(c, start, until);
    }
    let mut window = None;
    if matches!(start.reason, Intent::Launch | Intent::Documents) {
        use std::os::sumi::handle::IntoRawHandle;
        use sumi_window::{Event as WindowEvent, Window};
        check(names == ["application", "ctl", "ns", "window"])?;
        let end = startup::take("window").ok_or(Error::Invalid)?;
        let mut w = Window::connect(
            sumi_rt::Handle(end.into_raw_handle()),
            "Bundle check",
            320,
            200,
        )
        .map_err(|_| Error::Invalid)?;
        check(matches!(w.wait(), Ok(WindowEvent::Configure(_))))?;
        w.register().map_err(|_| Error::Invalid)?;
        use sumi_proto::window::desktop::*;
        let snow = std::env::args().next().as_deref() == Some("bin/snow");
        check(w.role(BACKGROUND, 0, 0) == Err(sumi_proto::UNAVAILABLE))?;
        check(w.observe(LIST, TITLES | GEOMETRY, 0, 0) == Err(sumi_proto::UNAVAILABLE))?;
        if snow {
            for field in [IDENTITY, INSPECT] {
                check(w.observe(LIST, GEOMETRY | field, 0, 0) == Err(sumi_proto::UNAVAILABLE))?;
            }
            w.observe(SUBSCRIBE, GEOMETRY, 0, 0)
                .map_err(|_| Error::Invalid)?;
            w.role(OVERLAY, 20, 20).map_err(|_| Error::Invalid)?;
        } else {
            check(w.role(OVERLAY, 20, 20) == Err(sumi_proto::UNAVAILABLE))?;
        }
        window = Some(w);
    } else {
        check(names == ["application", "ctl", "ns"])?;
    }
    let mut d = Dispatcher::<()>::new(start);
    check(c.register(&d, 0).is_err())?;
    let first = match start.reason {
        Intent::Launch | Intent::Documents => {
            let mut log = Log::default();
            while d.dispatch(&mut log) {}
            check(log.0 == [start.reason, start.reason, Intent::Reopen])?;
            if start.reason == Intent::Launch {
                Intent::New
            } else {
                Intent::Documents
            }
        }
        Intent::Login => {
            check(
                d.poll() == Some(Event::WillFinishLaunching(start))
                    && d.poll() == Some(Event::DidFinishLaunching(start))
                    && d.poll() == Some(Event::Ready)
                    && d.poll().is_none(),
            )?;
            Intent::Login
        }
        _ => return Err(Error::Invalid),
    };
    c.register(&d, first.bit() | Intent::Reopen.bit())?;
    if std::env::args().next().as_deref() == Some("bin/map") {
        optional(window.as_mut().ok_or(Error::Invalid)?, &c, until)?;
    }
    let deliveries: &[Intent] = if first == Intent::Documents {
        &[first, first, first, Intent::Reopen]
    } else {
        &[first, Intent::Reopen]
    };
    // What the issuer opens, each once. The first two can come in either order.
    let mut files = vec![
        ("Second.txt", &b"only the second file"[..]),
        ("Third.txt", b"third file"),
        ("Fourth.txt", b"fourth file"),
    ];
    for &expected in deliveries {
        if matches!(start.reason, Intent::Launch | Intent::Documents) {
            c.dispatch(until, |work| {
                if work.intent != expected {
                    return Reply::Failed;
                }
                if expected == Intent::Documents {
                    let Some(f) = work.transfer.as_ref() else {
                        return Reply::Failed;
                    };
                    let Some((name, false)) = &work.document else {
                        return Reply::Failed;
                    };
                    let Some(at) = files.iter().position(|(n, _)| n == name) else {
                        return Reply::Failed;
                    };
                    let (_, payload) = files.remove(at);
                    use std::os::sumi::handle::AsRawHandle;
                    let h = sumi_rt::Handle(f.as_raw_handle());
                    if sumi_rt::file::read_all(h, 128, until).is_ok_and(|s| s == payload)
                        && sumi_rt::ns::open(h, "First.txt", 0, until).is_err()
                    {
                        return Reply::Handled;
                    }
                    return Reply::Failed;
                }
                if work.transfer.is_none() && work.document.is_none() {
                    Reply::Handled
                } else {
                    Reply::Failed
                }
            })?;
        } else {
            let work = c.receive(until)?;
            check(work.intent == expected && work.transfer.is_none())?;
            c.complete(work.request, Reply::Handled)?;
        }
    }
    if std::env::args().next().as_deref() == Some("bin/snow") {
        use sumi_proto::window::desktop::*;
        let w = window.as_mut().ok_or(Error::Invalid)?;
        match c.receive(until) {
            Ok(work) => {
                check(work.intent == Intent::Reopen && work.transfer.is_none())?;
                reject_replacement()?;
                let revision = snow_neighbour(w, until)?;
                c.complete(work.request, Reply::Handled)?;
                let work = c.receive(until)?;
                check(work.intent == Intent::Reopen && work.transfer.is_none())?;
                let reset = next_windows(w, until)?;
                check(
                    reset.reason == RESYNC && reset.items.is_empty() && reset.revision > revision,
                )?;
                check(w.observe(LIST, GEOMETRY, 0, 0) == Err(sumi_proto::UNAVAILABLE))?;
                check(w.observe(SUBSCRIBE, GEOMETRY, 0, 0) == Err(sumi_proto::UNAVAILABLE))?;
                w.role(OVERLAY, 30, 30).map_err(|_| Error::Invalid)?;
                c.complete(work.request, Reply::Handled)?;
            }
            Err(Error::PeerClosed) => (),
            Err(e) => return Err(e),
        }
    }
    if let Some(w) = window {
        w.destroy().map_err(|_| Error::Invalid)?;
    }
    Ok(())
}

fn next_windows(
    w: &mut sumi_window::Window,
    until: u64,
) -> Result<sumi_proto::window::desktop::Windows, Error> {
    while sumi_rt::clock_get() < until {
        match w.poll().map_err(|_| Error::Invalid)? {
            Some(sumi_window::Event::Windows(v)) => return Ok(v),
            Some(_) => (),
            None => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
    Err(Error::TimedOut)
}

/// Reboot fixture only. The runner starts a client after Snow registers.
fn snow_neighbour(w: &mut sumi_window::Window, until: u64) -> Result<u64, Error> {
    use sumi_proto::window::{desktop::*, watch::ReadTile};
    let initial = next_windows(w, until)?;
    check(initial.reason == SNAPSHOT && initial.items.is_empty())?;
    let change = next_windows(w, until)?;
    check(change.reason == UPDATE && change.revision > initial.revision)?;
    let [item] = &change.items[..] else {
        return Err(Error::Invalid);
    };
    check(item.fields() == GEOMETRY && item.visible && item.id != w.identity().1)?;
    let tile = ReadTile {
        epoch: 1,
        target: item.id,
        revision: 0,
        x: 0,
        y: 0,
        w: 1,
        h: 1,
    };
    check(w.capture(tile).map(drop) == Err(sumi_proto::UNAVAILABLE))?;
    w.observe(UNSUBSCRIBE, GEOMETRY, 0, 0)
        .map_err(|_| Error::Invalid)?;
    w.observe(SUBSCRIBE, GEOMETRY, 0, 0)
        .map_err(|_| Error::Invalid)?;
    let fresh = next_windows(w, until)?;
    check(
        fresh.reason == SNAPSHOT && fresh.items == change.items && fresh.revision > change.revision,
    )?;
    Ok(fresh.revision)
}
