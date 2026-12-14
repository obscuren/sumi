//! SAB conformance client using only the public lifecycle API.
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
pub fn run() -> Result<(), Error> {
    use std::os::sumi::startup;
    let mut names = startup::names();
    names.sort();
    check(startup::terminal_marks() == 0)?;
    let endpoint = startup::take("application").ok_or(Error::Invalid)?;
    let until = deadline_after(8_000_000_000);
    let (mut c, start) = Connection::start(endpoint, 0, until)?;
    check(std::fs::read("/boot/bin/windowprobe").is_err() && std::fs::read_dir("/tmp").is_err())?;
    let mut window = None;
    if start.reason == Intent::Launch {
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
            w.observe(LIST, GEOMETRY, 0, 0)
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
        Intent::Launch => {
            let mut log = Log::default();
            while d.dispatch(&mut log) {}
            check(log.0 == [Intent::Launch, Intent::Launch, Intent::Reopen])?;
            Intent::New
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
    for expected in [first, Intent::Reopen] {
        if start.reason == Intent::Launch {
            c.dispatch(until, |work| {
                if work.intent == expected && work.transfer.is_none() {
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
                check(w.observe(LIST, GEOMETRY, 0, 0) == Err(sumi_proto::UNAVAILABLE))?;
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
