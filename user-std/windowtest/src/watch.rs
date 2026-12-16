//! No access to display, input devices, broker nodes or the other job.
use sumi_exchange::wire::{
    Message::{Applied, Denied, End, Ready, Start},
    channel,
};
use sumi_proto::{BAD_MESSAGE, Status, UNAVAILABLE, window::watch::*};
use sumi_rt::{bootstrap, deadline_after};
use sumi_window::{Event, Window};
pub fn run(owner: bool) -> Result<(), Status> {
    let mut boot = bootstrap();
    let report = boot
        .take(if owner { "watch-owner" } else { "watch-target" })
        .ok_or(BAD_MESSAGE)?;
    let (issuer, Start(id)) =
        channel::receive(report, None, deadline_after(10_000_000_000)).map_err(|_| BAD_MESSAGE)?
    else {
        return Err(BAD_MESSAGE);
    };
    let send = |m| channel::send(report, &m).map_err(|_| BAD_MESSAGE);
    let end = boot.take("window").ok_or(BAD_MESSAGE)?;
    let mut w = if owner {
        Window::connect(end, "Reader", 180, 120)?
    } else {
        Window::connect(end, "Canvas", 360, 240)?
    };
    if w.identity().1 != id {
        return Err(BAD_MESSAGE);
    }
    let mut active = None;
    let mut ready = false;
    let tile = |g: &WatchChanged| ReadTile {
        epoch: g.epoch,
        target: g.target,
        revision: 0,
        x: 0,
        y: 0,
        w: 32,
        h: 32,
    };
    let cmd = |g: &WatchChanged| Perform {
        epoch: g.epoch,
        target: g.target,
        command: 7,
    };
    loop {
        match w.wait()? {
            Event::Configure(c) => {
                if !w.prepare(c.serial)? {
                    return Err(BAD_MESSAGE);
                }
                let mut frame = w.frame().ok_or(BAD_MESSAGE)?;
                frame
                    .pixels()
                    .fill(if owner { 0xff718393 } else { 0xffcf684c });
                frame.commit()?;
            }
            Event::FrameDone(_) if !ready => {
                ready = true;
                if !owner {
                    w.permit_command(7)?
                }
                send(Ready)?;
            }
            Event::Watch(g) if owner => {
                match g.operation {
                    CAPTURE => {
                        let read = w.capture(tile(&g))?;
                        if read.pixels != vec![0xffcf684c; 1024] || w.perform(cmd(&g)).is_ok() {
                            return Err(BAD_MESSAGE);
                        }
                    }
                    AUTOMATE => {
                        if w.capture(tile(&g)).is_ok()
                            || w.perform(Perform {
                                command: 8,
                                ..cmd(&g)
                            })
                            .is_ok()
                        {
                            return Err(BAD_MESSAGE);
                        }
                        w.perform(cmd(&g))?;
                    }
                    0 => {
                        let previous: WatchChanged = active.take().ok_or(BAD_MESSAGE)?;
                        if previous.epoch >= g.epoch
                            || w.capture(tile(&previous)) != Err(UNAVAILABLE)
                            || w.perform(cmd(&previous)) != Err(UNAVAILABLE)
                        {
                            return Err(BAD_MESSAGE);
                        }
                        send(Denied)?;
                        if previous.operation == AUTOMATE {
                            break;
                        }
                        continue;
                    }
                    _ => return Err(BAD_MESSAGE),
                }
                active = Some(g);
                send(Applied)?;
            }
            Event::Synthetic(q) if !owner && q.command == 7 && q.owner != id => {
                send(Applied)?;
                let (_, End) =
                    channel::receive(report, Some(issuer), deadline_after(10_000_000_000))
                        .map_err(|_| BAD_MESSAGE)?
                else {
                    return Err(BAD_MESSAGE);
                };
                break;
            }
            Event::Input(q) if q.events.iter().all(|e| e.code >= 0xe0) => (),
            Event::Gesture(_) | Event::Input(_) | Event::Synthetic(_) | Event::Watch(_) => {
                return Err(BAD_MESSAGE);
            }
            _ => (),
        }
    }
    w.destroy()
}
