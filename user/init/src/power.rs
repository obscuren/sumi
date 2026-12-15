//! The power authority stays in init. Only privileged views carry the mount.
use super::*;
use alloc::collections::BTreeSet;
use sumi_power::{Action, Answer, Due, Schedule};
use sumi_proto::{header::Header, power as wire, screen};
use sumi_rt::{channel_write, deadline_after, ns, system_power};

pub(super) const VOTE: u64 = 7;
pub(super) struct Power {
    vote: Option<(Handle, Action, u64)>,
    log: Handle,
    node: Option<u64>,
    pub connections: BTreeSet<u64>,
    schedule: Schedule,
    notice: Option<Due>,
    final_message: String,
}

pub(super) fn wire(action: Action) -> u8 {
    match action {
        Action::PowerOff => wire::ACTION_POWER_OFF,
        Action::Reboot => wire::ACTION_REBOOT,
    }
}
fn name(action: Action) -> &'static str {
    match action {
        Action::PowerOff => "power off",
        Action::Reboot => "reboot",
    }
}

impl Power {
    pub fn new(log: Handle) -> Self {
        Self {
            log,
            vote: None,
            node: None,
            connections: BTreeSet::new(),
            schedule: Schedule::new(),
            notice: None,
            final_message: String::new(),
        }
    }

    pub fn bind(&mut self, server: &mut Server, view: Handle) -> Result<(), Status> {
        let (client, end) = channel_create().map_err(sumi_proto::from_error)?;
        self.node = Some(server.add_node(end).map_err(sumi_proto::from_error)?);
        ns::bind(
            view,
            sumi_config::POWER_NODE,
            client,
            deadline_after(5_000_000_000),
        )
    }

    pub fn open(&mut self, request: &OpenRequest<'_>) -> Option<Result<u32, Status>> {
        if request.from.is_none() || request.from != self.node {
            return None;
        }
        if !request.path.is_empty() || request.flags != 0 || request.on_behalf_of.is_none() {
            return Some(Err(sumi_proto::NOT_FOUND));
        }
        self.connections.insert(request.conn);
        Some(Ok(sumi_proto::kind::SERVICE))
    }

    pub fn request(&mut self, info: &MsgInfo, msg: &[u8]) -> Option<Reply> {
        let h = Header::decode(msg).ok()?;
        if h.txid == 0 || info.handles != 0 {
            return Some(Reply::status(&h, sumi_proto::BAD_MESSAGE));
        }
        let ans = sumi_power::answer(&mut self.schedule, msg, clock_get());
        let reply = Reply::status(&h, ans.status());
        let s = info.stamp;
        match ans {
            Answer::Scheduled {
                action,
                delay_s,
                notice,
            } => {
                let _ = debug_format(
                    self.log,
                    format_args!(
                        "{} in {delay_s} s asked by pid {} (uid {})",
                        name(action),
                        s.pid,
                        s.uid
                    ),
                );
                if let Due::Notice { message, .. } = &notice {
                    self.final_message = message.clone();
                }
                self.notice = Some(notice);
            }
            Answer::Cancelled { action, notice } => {
                let _ = debug_format(
                    self.log,
                    format_args!(
                        "{} cancelled by pid {} (uid {})",
                        name(action),
                        s.pid,
                        s.uid
                    ),
                );
                self.notice = Some(notice);
            }
            Answer::Refused(_) => {}
        }
        Some(reply)
    }

    // Use the event loop's absolute port deadline. Recheck even if packets are queued.
    pub fn poll(
        &mut self,
        view: Handle,
        port: Handle,
        login: Result<Option<Handle>, ()>,
    ) -> (Option<Action>, u64) {
        if let Some((vote, action, until)) = self.vote {
            let mut reply = [0];
            let mut info = MsgInfo::default();
            match sumi_rt::channel_read(vote, &mut reply, &mut [], &mut info) {
                Err(Error::ShouldWait) if clock_get() < until => return (None, until),
                Ok(()) if info.bytes == 1 && info.handles == 0 && reply == [1] => {
                    return self.stop(view, action);
                }
                _ => {
                    close(&[vote]);
                    self.vote = None;
                    return self.cancel(view, action);
                }
            }
        }
        if let Some(n) = self.notice.take() {
            self.notify(view, n);
        }
        if let Some(due) = self.schedule.tick(clock_get()) {
            if let Due::Stop(a) = due {
                match login {
                    Ok(None) => return self.stop(view, a),
                    Ok(Some(h)) => {
                        // Session numbers are never zero. A zero view response carries
                        // a fresh reply channel instead of a namespace. A late reply
                        // therefore cannot approve a different request.
                        if let Ok((vote, peer)) = channel_create() {
                            if wait_async(
                                vote,
                                sumi_rt::SIG_READABLE | sumi_rt::SIG_PEER_CLOSED,
                                port,
                                VOTE,
                            )
                            .is_ok()
                                && channel_write(h, &[0; 4], &[peer]).is_ok()
                            {
                                let until = deadline_after(180_000_000_000);
                                self.vote = Some((vote, a, until));
                                let _ = debug_write(self.log, "waiting for desktop applications");
                                return (None, until);
                            }
                            close(&[vote, peer]);
                        }
                    }
                    Err(()) => (),
                }
                return self.cancel(view, a);
            }
            self.notify(view, due);
        }
        (None, self.schedule.next_deadline().unwrap_or(WAIT_FOREVER))
    }
    fn stop(&self, view: Handle, action: Action) -> (Option<Action>, u64) {
        let _ = debug_format(
            self.log,
            format_args!("{}: stopping the system", name(action)),
        );
        self.notify(view, Due::Stop(action));
        (Some(action), 0)
    }
    fn cancel(&mut self, view: Handle, action: Action) -> (Option<Action>, u64) {
        self.schedule = Schedule::new();
        let _ = debug_format(
            self.log,
            format_args!("{} cancelled by desktop", name(action)),
        );
        self.notify(
            view,
            Due::Notice {
                kind: screen::NOTICE_CANCELLED,
                action,
                deadline_ns: clock_get(),
                message: String::new(),
            },
        );
        (None, WAIT_FOREVER)
    }
    fn notify(&self, view: Handle, due: Due) {
        let (kind, action, deadline_ns, message) = match due {
            Due::Notice {
                kind,
                action,
                deadline_ns,
                message,
            } => (kind, action, deadline_ns, message),
            Due::Stop(action) => (
                screen::NOTICE_GOING_DOWN,
                action,
                clock_get(),
                self.final_message.clone(),
            ),
        };
        let mut buf = [0; 512];
        let result = (|| -> Result<(), Status> {
            let n = screen::Notice {
                kind,
                action: wire(action),
                deadline_ns,
                message: &message,
            }
            .encode(&mut buf)?;
            let (c, _) = ns::open(
                view,
                sumi_config::NOTICE_NODE,
                0,
                deadline_after(1_000_000_000),
            )?;
            let result = channel_write(c, &buf[..n], &[]);
            close(&[c]);
            result.map_err(sumi_proto::from_error)
        })();
        if let Err(status) = result {
            let _ = debug_format(self.log, format_args!("notice not shown: {status}"));
        }
    }
}

pub(super) fn finish(log: Handle, authority: Option<Handle>, action: Action, port: Handle) -> ! {
    let (line, op) = match action {
        Action::PowerOff => ("powering off", sumi_rt::POWER_OFF),
        Action::Reboot => ("restarting", sumi_rt::RESTART),
    };
    let _ = debug_write(log, line);
    let error = authority.map_or(Error::BadHandle, |h| system_power(h, op));
    let _ = debug_format(
        log,
        format_args!("{} failed: {error:?}; the system is stopped", name(action)),
    );
    loop {
        let _ = port_wait(port, WAIT_FOREVER);
    }
}
