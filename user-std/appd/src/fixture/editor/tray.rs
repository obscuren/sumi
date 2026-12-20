use super::*;
pub(in crate::fixture) fn exercise(
    log: Handle,
    view: Handle,
    root: Handle,
    parent: Handle,
) -> Check<()> {
    use std::os::sumi::handle::IntoRawHandle;
    use sumi_proto::{
        app::control::{Answer, Open, ResultCode},
        window::admission::Component,
    };
    use sumi_rt::{MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write};
    let (a, b) = channel_create().map_err(err)?;
    let (local, remote) = (own(a), own(b));
    let worker = std::thread::spawn(move || -> Check<()> {
        let recv = |h: Handle| -> Check<(Stamp, Vec<u8>)> {
            let mut b = vec![0; 64];
            wait_one(
                h,
                SIG_READABLE | SIG_PEER_CLOSED,
                deadline_after(30_000_000_000),
            )
            .map_err(err)?;
            let mut info = MsgInfo::default();
            channel_read(h, &mut b, &mut [], &mut info).map_err(err)?;
            b.truncate(info.bytes as usize);
            Ok((info.stamp, b))
        };
        let issuer = raw(&remote);
        let mut b = [0; 128];
        let n = Open {
            serial: 1,
            target: 0,
            directory: "Meter.app",
            intent: Intent::Login,
        }
        .encode(&mut b)
        .map_err(err)?;
        channel_write(issuer, &b[..n], &[]).map_err(err)?;
        let (_, reply) = recv(issuer)?;
        let answer = Answer::decode(&reply).map_err(err)?;
        if answer.result != ResultCode::Handled {
            return Err(format!("tray owner {answer:?}"));
        }
        let _ = debug_write(log, "tray owner running without a window");
        let bar = start_panel(view, parent)?;
        let _ = debug_write(log, "real panel joined tray exercise");
        let mut token = 0;
        for serial in 2u64..=3 {
            let (a, b) = channel_create().map_err(err)?;
            let (report, tx) = (own(a), own(b));
            let t = Task::launch(view, parent, Some(tx), "tray")?;
            let lease = Lease::component(view, raw(&t.h), t.owner, Component::Tray, until())
                .map_err(err)?;
            let mut bind = b"ST01".to_vec();
            bind.extend(serial.to_le_bytes());
            bind.extend(t.owner.pid.to_le_bytes());
            bind.extend(t.owner.app.to_le_bytes());
            channel_write(issuer, &bind, &[raw(&t.h)]).map_err(err)?;
            let _ = t.h.into_raw_handle();
            let (_, reply) = recv(issuer)?;
            let answer = Answer::decode(&reply).map_err(err)?;
            if answer.result != ResultCode::Reset {
                return Err(format!("tray host {answer:?}"));
            }
            let next = || -> Check<(u8, bool, bool, u64, u8)> {
                let (stamp, b) = recv(raw(&report))?;
                require(Owner::from(&stamp) == t.owner && b.len() == 13)?;
                let width = sumi_exchange::program::Menu::Tray(u32::from(b[12]))
                    .encode()
                    .map_err(err)?;
                channel_write(raw(&bar.0.h), &width, &[]).map_err(err)?;
                Ok((
                    b[0],
                    b[1] != 0,
                    b[2] != 0,
                    u64::from_le_bytes(b[3..11].try_into().unwrap()),
                    b[11],
                ))
            };
            let (n, _, _, found, _) = next()?;
            require(n == 1 && found != 0)?;
            if serial == 2 {
                token = found;
                let _ = debug_write(log, "tray host presented item");
            } else {
                require(token == found)?;
                let _ = debug_write(log, "replacement tray host rediscovered item");
                let mut hovered = false;
                let mut updated = false;
                let mut replacement = 0;
                enum Notice {
                    Waiting,
                    Displayed,
                    Quiet,
                    Restored,
                    Opened,
                }
                let mut notice = Notice::Waiting;
                let mut confirmed = false;
                loop {
                    let (count, hover, confirm, id, progress) = next()?;
                    if count == 0 {
                        require(confirmed)?;
                        break;
                    }
                    if hover && !hovered {
                        hovered = true;
                        let _ = debug_write(log, "tray tooltip shown");
                    }
                    if id != token && !updated {
                        require(hovered)?;
                        updated = true;
                        replacement = id;
                        let _ = debug_write(log, "tray owner reopened and replaced item");
                    }
                    // Reports follow FrameDone. Meter posts exactly one completed
                    // item, so it must survive both middle clicks without a repost.
                    match (&notice, progress) {
                        (Notice::Waiting, 100) => {
                            require(updated && id == replacement)?;
                            notice = Notice::Displayed;
                            let _ = debug_write(log, "notice replaced with completed progress");
                        }
                        (Notice::Displayed, 255) => {
                            require(id == replacement)?;
                            notice = Notice::Quiet;
                            let _ = debug_write(log, "quiet mode hid completed notice");
                        }
                        (Notice::Quiet, 100) => {
                            require(id == replacement)?;
                            notice = Notice::Restored;
                            let _ =
                                debug_write(log, "leaving quiet mode restored completed notice");
                        }
                        (Notice::Restored, _) if id != replacement => {
                            notice = Notice::Opened;
                            let _ = debug_write(log, "notice invoked live action");
                        }
                        _ => (),
                    }
                    if confirm && !confirmed {
                        require(matches!(notice, Notice::Opened))?;
                        confirmed = true;
                        let _ = debug_write(log, "tray quit confirmation shown");
                    }
                }
            }
            drop(t._guard);
            let mut child = t.child;
            wait_one(Handle(child.process()), SIG_EXITED, until()).map_err(err)?;
            let _ = child.wait().map_err(err)?;
            lease.release(until()).map_err(err)?;
        }
        stop_component(bar)?;
        let _ = debug_write(log, "tray item withdrawn after owner exit");
        Ok(())
    });
    let result = crate::driver::serve(raw(&local), root, view, parent);
    drop(local);
    worker
        .join()
        .map_err(|_| "tray issuer panicked".to_string())??;
    result.map_err(err)
}
