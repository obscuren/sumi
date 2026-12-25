//! The keyboard and mouse (opened again when their driver restarts) and the wall clock: a
//! part of the program (see `main.rs`), moved out of `program.rs` as it was (ruling K25).

use super::*;

impl Display {
    /// Watches device `i`, or tries it again later.
    pub(super) fn watch(&mut self, i: usize) {
        let dev = &mut self.devices[i];
        let Some(conn) = dev.conn else { return };
        if let Err(e) = wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, self.port, dev.key) {
            let (name, mouse) = (dev.name, dev.key == KEY_MOUSE);
            close(&[conn]);
            dev.conn = None;
            if !mouse {
                self.latch.lost();
            }
            self.state.device_closed(mouse, clock_get());
            self.say(format_args!("cannot watch the {name}: {e:?}"));
            self.later(i);
        }
    }

    /// Tries device `i` again after [`RETRY_NS`].
    pub(super) fn later(&mut self, i: usize) {
        self.devices[i].retry_at = Some(deadline_after(RETRY_NS));
        self.arm();
    }

    /// Sets the retry timer for the earliest device waiting to be tried again, if any.
    fn arm(&mut self) {
        let at = self.devices.iter().filter_map(|d| d.retry_at).min();
        let Some(at) = at else { return };
        let armed = timer_set(self.retry, at).and_then(|()| {
            if !self.retry_watched {
                wait_async(self.retry, SIG_SIGNALED, self.port, KEY_RETRY)?;
                self.retry_watched = true;
            }
            Ok(())
        });
        if let Err(e) = armed {
            self.say(format_args!("retry timer: {e:?}"));
        }
    }

    /// The retry timer fired: opens each device whose time has come.
    pub(super) fn retry(&mut self) {
        self.retry_watched = false;
        let now = clock_get();
        for i in 0..self.devices.len() {
            let dev = &mut self.devices[i];
            if dev.conn.is_some() || dev.retry_at.is_none_or(|at| at > now) {
                continue;
            }
            dev.retry_at = None;
            match ns::open(self.view, dev.path, 0, deadline_after(REOPEN_NS)) {
                Ok((conn, _)) => {
                    if dev.key == KEY_KBD {
                        // Only a first attach opens the startup window (6J-3).
                        self.latch.attached(clock_get());
                    }
                    let dev = &mut self.devices[i];
                    dev.conn = Some(conn);
                    dev.generation = 0;
                    dev.failure_said = false;
                    let mouse = dev.key == KEY_MOUSE;
                    self.state.device_opened(mouse, clock_get());
                    let name = dev.name;
                    self.say(format_args!("{name} open again"));
                    self.watch(i);
                }
                Err(status) => {
                    // Said once an outage: its input is lost until the device opens (D7).
                    if !dev.failure_said {
                        dev.failure_said = true;
                        let (name, path) = (dev.name, dev.path);
                        self.say(format_args!(
                            "cannot open the {name} again ({path}: {}); trying again",
                            StatusName(status)
                        ));
                    }
                    self.later(i);
                }
            }
        }
        // A device whose time had not quite come when the timer fired (the keyboard and the
        // mouse close together when `i8042` restarts, microseconds apart) is still waiting:
        // without this it would never be tried again.
        self.arm();
    }

    /// Reads device `i`'s queued events into the state; watches it again, or, if its driver
    /// closed it, tries it again later.
    pub(super) fn input(&mut self, i: usize) {
        let Some(conn) = self.devices[i].conn else {
            return;
        };
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut closed = false;
        for _ in 0..READS_PER_WAKE {
            let mut info = MsgInfo::default();
            match channel_read(conn, &mut self.buf, &mut handles, &mut info) {
                Ok(()) => {
                    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                    let msg = &self.buf[..(info.bytes as usize).min(self.buf.len())];
                    if info.handles != 0 {
                        closed = true;
                        break;
                    }
                    match DeviceMessage::decode(msg, &mut self.devices[i].generation) {
                        Ok(message) => {
                            let mouse = self.devices[i].key == KEY_MOUSE;
                            if !mouse {
                                // The startup Shift latch sees the keyboard first (6J-3).
                                match &message {
                                    DeviceMessage::Events(events) => {
                                        for e in &events.events {
                                            self.latch.key(e);
                                        }
                                    }
                                    DeviceMessage::Reset(_) => self.latch.lost(),
                                }
                            }
                            self.state.device_message(message, mouse)
                        }
                        Err(_) => {
                            closed = true;
                            break;
                        }
                    }
                }
                Err(Error::ShouldWait) => break,
                Err(_) => {
                    closed = true;
                    break;
                }
            }
        }
        if closed {
            let mouse = self.devices[i].key == KEY_MOUSE;
            if !mouse {
                self.latch.lost();
            }
            self.state.device_closed(mouse, clock_get());
            close(&[conn]);
            self.devices[i].conn = None;
            let name = self.devices[i].name;
            self.say(format_args!("the {name} closed; opening it again"));
            self.later(i);
        } else {
            self.watch(i);
        }
    }
}

/// Opens `path` (waiting up to [`OPEN_NS`] for it), logging `<name> open` or why not.
pub(super) fn open_device(log: Handle, view: Handle, path: &str, name: &str) -> Option<Handle> {
    match ns::open_wait(view, path, 0, deadline_after(OPEN_NS)) {
        Ok((conn, _)) => {
            let _ = debug_format(log, format_args!("{name} open"));
            Some(conn)
        }
        Err(s) => {
            let _ = debug_format(log, format_args!("cannot open {path}: {}", StatusName(s)));
            None
        }
    }
}

/// Waits, up to [`OPEN_NS`], until the kernel has the date or knows that there is none
/// (`clockd`), so that the first row shows the right time. Without a date the row counts from
/// 1970; [`wall`] asks each time, so a date that comes later is shown too.
pub(super) fn wait_for_clock(log: Handle) {
    if wall_clock_wait(deadline_after(OPEN_NS)).is_none()
        && let Some(why) = wall_clock_missing()
    {
        let _ = debug_format(log, format_args!("{why}: the time counts from 1970"));
    }
}

/// The time now, since 1970 (since boot when the system has no date): the kernel's clock,
/// asked at each call, as it may be set or changed while `dispd` runs.
pub(super) fn wall() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}
