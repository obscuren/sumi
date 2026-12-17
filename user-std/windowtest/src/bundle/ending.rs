//! Two ordinary session participants. Writer has an unsaved revision,
//! Helper cancels the second logout. Login and display control stay in services.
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
    let mut cancelled = 0;
    let mut draft = if writer {
        b"revision 1".to_vec()
    } else {
        b"helper".to_vec()
    };
    let mut pending_save = None;
    let mut deferred = None;
    loop {
        match c.incoming(deadline_after(15_000_000_000))? {
            Incoming::Work(work) => {
                if work.intent == Intent::Reopen {
                    check(cancelled > 0 && app.main_window() == Some(start.window))?;
                    if cancelled == 1 {
                        draft.extend_from_slice(b" edited");
                    } else {
                        let expected: &[u8] = if writer {
                            b"revision 1 edited"
                        } else {
                            b"helper edited"
                        };
                        check(cancelled == 2 && draft == expected)?;
                    }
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
                        Event::ShouldTerminate(t) if !writer && cancelled == 1 => {
                            check(app.decide(t, Vote::Defer))?;
                            c.flush_votes(&mut app)?;
                            let until = deadline_after(5_000_000_000);
                            while !std::path::Path::new("/data/cancel")
                                .try_exists()
                                .map_err(|_| Error::Invalid)?
                            {
                                if sumi_rt::clock_get() >= until {
                                    return Err(Error::TimedOut);
                                }
                                std::thread::sleep(std::time::Duration::from_millis(10));
                            }
                            check(app.decide(t, Vote::Cancel))?;
                            deferred = Some(t);
                        }
                        Event::ShouldTerminate(t) if writer => {
                            // Hold a real unpublished save open during logout.
                            use std::io::Write;
                            let mut f = std::fs::File::create("/data/saving")
                                .map_err(|_| Error::Invalid)?;
                            f.write_all(&draft).map_err(|_| Error::Invalid)?;
                            check(app.decide(t, Vote::Defer))?;
                            c.flush_votes(&mut app)?;
                            if t.termination()
                                .is_some_and(|(reason, _)| reason == Reason::Shutdown)
                            {
                                f.sync_all().map_err(|_| Error::Invalid)?;
                                drop(f);
                                std::fs::rename("/data/saving", "/data/saved")
                                    .map_err(|_| Error::Invalid)?;
                                check(app.decide(t, Vote::Allow))?;
                            } else {
                                pending_save = Some(f);
                                deferred = Some(t)
                            }
                        }
                        Event::TerminationCancelled(a) => {
                            if writer {
                                drop(pending_save.take().ok_or(Error::Invalid)?);
                                check(
                                    std::fs::read("/data/saving").map_err(|_| Error::Invalid)?
                                        == draft,
                                )?;
                                std::fs::remove_file("/data/saving").map_err(|_| Error::Invalid)?;
                            }
                            if let Some(t) = deferred.take() {
                                check(!app.decide(t, Vote::Allow))?
                            }
                            check(
                                q.attempt == a && !app.prepared() && app.main_window().is_some(),
                            )?;
                            cancelled += 1;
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
