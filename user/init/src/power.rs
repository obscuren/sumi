//! The power authority stays in init. Only privileged views carry the mount.
use super::*;
use alloc::collections::BTreeSet;
use sumi_power::{Action, Answer, Due, Schedule};
use sumi_proto::{header::Header, power as wire, screen};
use sumi_rt::{channel_write, deadline_after, ns, system_power};

pub(super) struct Power {
    log: Handle,
    node: Option<u64>,
    pub connections: BTreeSet<u64>,
    schedule: Schedule,
    notice: Option<Due>,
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
            node: None,
            connections: BTreeSet::new(),
            schedule: Schedule::new(),
            notice: None,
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
    pub fn poll(&mut self, view: Handle) -> (Option<Action>, u64) {
        if let Some(n) = self.notice.take() {
            self.notify(view, n);
        }
        if let Some(due) = self.schedule.tick(clock_get()) {
            if let Due::Stop(a) = due {
                let _ = debug_format(self.log, format_args!("{}: stopping the system", name(a)));
                self.notify(view, due);
                return (Some(a), 0);
            }
            self.notify(view, due);
        }
        (None, self.schedule.next_deadline().unwrap_or(WAIT_FOREVER))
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
                String::new(),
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
