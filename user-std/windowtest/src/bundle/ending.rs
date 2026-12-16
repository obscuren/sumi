//! Two ordinary session participants. Writer has an unsaved revision,
//! Helper is ready immediately. Login and display control stay in services.
use super::*;
use std::os::sumi::{handle::IntoRawHandle, startup};
use sumi_app::{Vote, activation::Incoming};
use sumi_proto::app::termination::{Reason, Step};
use sumi_window::{Event as WindowEvent, Window};
pub fn run(mut c: Connection, mut start: Launch, writer: bool) -> Result<(), Error> {
    let end = startup::take("window").ok_or(Error::Invalid)?;
    let bad = |_| Error::Invalid;
    let mut window = Window::connect(
        sumi_rt::Handle(end.into_raw_handle()),
        if writer { "Writer" } else { "Helper" },
        if writer { 360 } else { 220 },
        160,
    )
    .map_err(bad)?;
    start.window = window.identity().1;
    let mut app = Dispatcher::<()>::new(start);
    while app.poll().is_some() {}
    loop {
        match window.wait().map_err(bad)? {
            WindowEvent::Configure(config) => {
                check(window.prepare(config.serial).map_err(bad)?)?;
                let mut frame = window.frame().ok_or(Error::Invalid)?;
                frame
                    .pixels()
                    .fill(if writer { 0xff426868 } else { 0xffcf684c });
                frame.commit().map_err(bad)?;
            }
            WindowEvent::FrameDone(_) => break,
            _ => (),
        }
    }
    app.opened();
    while app.poll().is_some() {}
    c.register(
        &app,
        Intent::New.bit() | Intent::Reopen.bit() | Intent::Launch.bit(),
    )?;
    let mut cancelled = false;
    let mut deferred = None;
    loop {
        match c.incoming(deadline_after(15_000_000_000))? {
            Incoming::Work(work) => {
                if work.intent == Intent::Reopen {
                    check(cancelled && app.main_window() == Some(start.window))?
                }
                c.complete(work.request, Reply::Handled)?;
            }
            Incoming::Termination(q) => {
                check(app.session_message(q))?;
                if q.step == Step::Force && writer {
                    // Deliberately stall this job until the session owner kills it.
                    let port = sumi_rt::port_create()?;
                    let _ = sumi_rt::port_wait(port, deadline_after(8_000_000_000));
                    return Err(Error::TimedOut);
                }
                while let Some(event) = app.poll() {
                    match event {
                        Event::ShouldTerminate(t) if writer => {
                            check(app.decide(t, Vote::Defer))?;
                            c.flush_votes(&mut app)?;
                            if t.termination()
                                .is_some_and(|(reason, _)| reason == Reason::Shutdown)
                            {
                                use std::io::Write;
                                let mut f = std::fs::File::create("/data/saved")
                                    .map_err(|_| Error::Invalid)?;
                                f.write_all(b"revision 1")
                                    .and_then(|_| f.sync_all())
                                    .map_err(|_| Error::Invalid)?;
                                check(app.decide(t, Vote::Allow))?;
                            } else {
                                deferred = Some(t)
                            }
                        }
                        Event::TerminationCancelled(a) => {
                            if let Some(t) = deferred.take() {
                                check(!app.decide(t, Vote::Allow))?
                            }
                            check(
                                q.attempt == a && !app.prepared() && app.main_window().is_some(),
                            )?;
                            cancelled = true;
                        }
                        Event::WillTerminate => {
                            let text = if q.step == Step::Commit {
                                b"commit"
                            } else {
                                b"forced"
                            };
                            std::fs::write("/data/ended", text).map_err(|_| Error::Invalid)?;
                            return Ok(());
                        }
                        other => app.default_action(&other),
                    }
                }
                c.flush_votes(&mut app)?;
            }
        }
    }
}
