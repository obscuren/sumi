//! Windowless SAB conformance client using only the public lifecycle API.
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
    check(names == ["application", "ctl", "ns"] && startup::terminal_marks() == 0)?;
    let endpoint = startup::take("application").ok_or(Error::Invalid)?;
    let until = deadline_after(8_000_000_000);
    let (mut c, start) = Connection::start(endpoint, 0, until)?;
    check(std::fs::read("/boot/bin/windowprobe").is_err() && std::fs::read_dir("/tmp").is_err())?;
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
    Ok(())
}
