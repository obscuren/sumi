//! Supervise the broker from logind. Its job is the authenticated
//! probe's job. Never give it identity authority or a verification path.
use super::*;
use std::os::sumi::{
    handle::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::CommandExt,
};
use std::process::{Child, Command, Stdio};
use sumi_rt::{APP_JOB_RIGHTS, handle_duplicate, quota_create};

use logind::logout::{Logout, Update};
use sumi_exchange::ending::{Frame, MAX};
pub(crate) const KEY_END: u64 = 8;
pub(crate) const KEY_BROKER: u64 = 6;
pub(super) struct Broker {
    channel: OwnedHandle,
    process: Child,
    control: OwnedHandle,
    end: Logout,
}
fn own(h: Handle) -> OwnedHandle {
    // SAFETY: only called for newly returned, uniquely owned handles.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}
impl Broker {
    fn ending(&self) -> Handle {
        Handle(self.control.as_raw_handle())
    }
    fn watch_control(&self, port: Handle) -> Result<(), Error> {
        wait_async(self.ending(), SIG_READABLE | SIG_PEER_CLOSED, port, KEY_END)
    }
    fn issue(&self, m: &Frame) -> Result<(), ()> {
        channel_write(self.ending(), &m.encode().map_err(|_| ())?, &[]).map_err(|_| ())
    }
    pub(super) fn begin(&mut self, shutdown: bool) -> Result<(), ()> {
        let m = self.end.prepare(shutdown).map_err(|_| ())?;
        self.issue(&m)
    }
    pub(super) fn decide(&mut self, force: bool) -> Result<(), ()> {
        if let Some(q) = self.end.decision(force).map_err(|_| ())? {
            self.issue(&q)?
        }
        Ok(())
    }
    pub(super) fn expire(&mut self) {
        if let Ok(Some(q)) = self.end.expire() {
            let _ = self.issue(&q);
        }
    }
    pub(super) fn committing(&self) -> bool {
        self.end.committing()
    }
    pub(super) fn waiting(&mut self) -> bool {
        self.end.waiting()
    }
    pub(super) fn undecided(&self) -> bool {
        self.end.undecided()
    }
    pub(super) fn withdrawing(&self) -> bool {
        self.end.withdrawing()
    }
    pub(super) fn countdown(&self, msg: &[u8]) {
        let _ = channel_write(self.raw(), msg, &[]);
    }
    fn raw(&self) -> Handle {
        Handle(self.channel.as_raw_handle())
    }
    fn arm(&self, port: Handle) -> Result<(), Error> {
        wait_async(self.raw(), SIG_READABLE | SIG_PEER_CLOSED, port, KEY_BROKER)
    }
    pub(super) fn link(
        &self,
        serial: u64,
        grant: Option<(sumi_exchange::Peer, OwnedHandle)>,
    ) -> Result<(), ()> {
        use std::os::sumi::handle::IntoRawHandle;
        let b = sumi_exchange::link::Link {
            serial,
            shell: grant.as_ref().map(|(p, _)| *p),
        }
        .encode();
        if let Some((_, end)) = grant {
            channel_write(self.raw(), &b, &[Handle(end.as_raw_handle())]).map_err(|_| ())?;
            let _ = end.into_raw_handle();
        } else {
            channel_write(self.raw(), &b, &[]).map_err(|_| ())?;
        }
        Ok(())
    }
    pub(super) fn send(&self, m: Message<'_>) -> Result<(), Error> {
        let mut b = [0; CAP];
        let n = m.encode(&mut b).map_err(|_| Error::Invalid)?;
        channel_write(self.raw(), &b[..n], &[])
    }
}
impl Logind {
    pub(super) fn request_view(&mut self) -> Result<(), String> {
        let s = self.desk.session.as_ref().ok_or("no session")?;
        let h = self.desk.views.ok_or("no issuer")?;
        let quota =
            quota_create(logind::view::VIEW_QUOTA_PAGES).map_err(|e| format!("quota {e:?}"))?;
        let mut request = [0; 8];
        request[..4].copy_from_slice(&s.number.to_le_bytes());
        request[4..].copy_from_slice(&s.account.uid.to_le_bytes());
        if let Err(e) = channel_write(h, &request, &[quota]) {
            close(&[quota]);
            return Err(format!("view request {e:?}"));
        }
        self.desk.stage = Stage::Starting;
        self.desk.until = deadline_after(3 * SECOND);
        Ok(())
    }
    pub(crate) fn desktop_view(&mut self) {
        let Some(h) = self.desk.views else { return };
        let mut b = [0; 4];
        let mut v = [Handle(0)];
        let mut info = MsgInfo::default();
        if channel_read(h, &mut b, &mut v, &mut info).is_err() {
            self.desk.views = None;
            close(&[h]);
            return self.terminate_desktop();
        }
        let view = (info.handles == 1).then(|| own(v[0]));
        if wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, self.port, KEY_VIEW).is_err() {
            return self.disconnected();
        }
        if b == [0; 4] && info.bytes == 4 {
            if let Some(reply) = view {
                self.prepare_stop(reply);
            }
            return;
        }
        if self.desk.stage == Stage::Starting
            && self
                .desk
                .session
                .as_ref()
                .is_some_and(|s| s.number == u32::from_le_bytes(b) && s.broker.is_none())
        {
            let Some(view) = view else {
                return self.terminate_desktop();
            };
            if let Err(why) = self.start_broker(view) {
                self.say(format_args!("cannot start desktop broker {why}"));
                self.terminate_desktop();
            }
        }
    }
    pub(super) fn approve_stop(&mut self) {
        self.desk.committed = false;
        if let Some(h) = self.desk.shutdown.take() {
            self.desk.halted = channel_write(Handle(h.as_raw_handle()), &[1], &[]).is_ok();
        }
    }
    fn prepare_stop(&mut self, reply: OwnedHandle) {
        if self.desk.draining.is_some() || self.desk.shutdown.is_some() || self.desk.halted {
            return;
        }
        let locked = self.desk.session.as_ref().map(|s| s.locked);
        match self.desk.stage.stop(locked) {
            Stop::Approve => {
                self.desk.shutdown = Some(reply);
                self.approve_stop();
            }
            // A locked session stays locked throughout. `dispd` offers to force it only to
            // the administrator who asked for the shutdown on the lock screen.
            Stop::Ask => {
                let Some(b) = self.desk.session.as_mut().and_then(|s| s.broker.as_mut()) else {
                    return;
                };
                if b.begin(true).is_err() {
                    return;
                }
                self.desk.shutdown = Some(reply);
                self.desk.power_until = deadline_after(120 * SECOND);
                self.desk.stage = Stage::Ending;
                self.desk.until = deadline_after(2 * SECOND);
                self.notify_desktop(Kind::Shutdown);
            }
            Stop::Refuse => self.say(format_args!("shutdown refused while desktop is busy")),
        }
    }
    fn start_broker(&mut self, view: OwnedHandle) -> Result<(), String> {
        let s = self.desk.session.as_mut().ok_or("no session")?;
        let dup = || {
            handle_duplicate(s.job, APP_JOB_RIGHTS)
                .map(own)
                .map_err(|e| format!("job {e:?}"))
        };
        let (a, b) = channel_create().map_err(|e| format!("channel {e:?}"))?;
        let (channel, peer) = (own(a), own(b));
        let (c, t) = channel_create().map_err(|e| format!("control {e:?}"))?;
        let (control, endpoint) = (own(c), own(t));
        let account = &s.account;
        let mut command = Command::new("/boot/bin/appd");
        if self.desk.profile == Some(Profile::Desktop) {
            command.arg("--desktop-capacity");
        }
        let process = command
            .current_dir("/")
            .env_clear()
            .env("USER", &account.name)
            .env("HOME", &account.home)
            .env("TZ", self.zone.to_string())
            .session(None)
            .terminal(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("job", dup()?)
            .handle("ns", view)
            .handle("desktop-login", peer)
            .handle("session-control", endpoint)
            .identity(self.authority.0, account.uid, account.gid, &account.groups)
            .job(dup()?)
            .spawn()
            .map_err(|e| format!("spawn {e}"))?;
        let broker = Broker {
            channel,
            process,
            control,
            end: Logout::default(),
        };
        broker
            .watch_control(self.port)
            .map_err(|e| format!("control {e:?}"))?;
        broker.arm(self.port).map_err(|e| format!("watch {e:?}"))?;
        s.broker = Some(broker);
        self.desk.stage = Stage::Starting;
        self.desk.until = deadline_after(12 * SECOND);
        Ok(())
    }
    pub(crate) fn end_packet(&mut self) {
        if self.end_update().is_err() {
            self.terminate_desktop()
        }
    }
    fn end_update(&mut self) -> Result<(), ()> {
        let Some(s) = self.desk.session.as_mut() else {
            return Ok(());
        };
        let Some(b) = s.broker.as_mut() else {
            return Ok(());
        };
        let mut buf = [0; MAX];
        let mut info = MsgInfo::default();
        match channel_read(b.ending(), &mut buf, &mut [], &mut info) {
            Err(Error::ShouldWait) => return Ok(()),
            Ok(())
                if self.desk.stage == Stage::Ending
                    && Some(info.stamp.app) == s.app
                    && info.stamp.uid == s.account.uid
                    && info.stamp.pid == u64::from(b.process.id())
                    && info.handles == 0 => {}
            _ => return Err(()),
        }
        let m = Frame::decode(&buf[..info.bytes as usize]).map_err(|_| ())?;
        let number = s.number;
        let update = b.end.receive(&m).map_err(|_| ())?;
        if update != Update::Finished {
            b.watch_control(self.port).map_err(|_| ())?
        }
        match update {
            Update::Await => {
                if self.desk.until == WAIT_FOREVER && b.waiting() {
                    self.notify_desktop(Kind::Waiting)
                }
            }
            Update::Send(commit) => {
                b.issue(&commit)?;
                self.desk.until = deadline_after(3 * SECOND);
                if b.committing() {
                    self.desk.power_until = WAIT_FOREVER;
                    self.say(format_args!("desktop session {number} ready to commit"));
                }
            }
            Update::Resume => {
                self.desk.power_until = WAIT_FOREVER;
                self.desk.shutdown = None;
                self.desk.stage = Stage::resumed(s.locked);
                self.desk.until = WAIT_FOREVER;
                self.notify_desktop(Kind::Refused);
            }
            Update::Finished => {
                self.desk.committed = self.desk.shutdown.is_some();
                self.say(format_args!("desktop session {number} logout committed"));
                self.terminate_desktop();
            }
        }
        Ok(())
    }
    pub(crate) fn broker_packet(&mut self) {
        let Some(s) = self.desk.session.as_mut() else {
            return;
        };
        let Some(b) = s.broker.as_ref() else { return };
        let mut buf = [0; CAP];
        let mut info = MsgInfo::default();
        match channel_read(b.raw(), &mut buf, &mut [], &mut info) {
            // The final control reply can be queued when the owner's
            // other channel closes. Drain it on the independent port key.
            Err(Error::PeerClosed) if b.end.committing() => return,
            Err(Error::ShouldWait) => return,
            Ok(())
                if Some(info.stamp.app) == s.app
                    && info.stamp.uid == s.account.uid
                    && info.stamp.pid == u64::from(b.process.id())
                    && info.handles == 0 => {}
            _ => {
                self.say(format_args!("desktop broker disconnected"));
                return self.terminate_desktop();
            }
        }
        let Ok(m) = Message::decode(&buf[..info.bytes as usize], 0) else {
            return self.terminate_desktop();
        };
        if b.arm(self.port).is_err() {
            return self.terminate_desktop();
        }
        let number = s.number;
        match self.desk.stage.chosen(m.kind) {
            Some(Chosen::Forward) => return self.notify_desktop(m.kind),
            Some(Chosen::Ignore) => return,
            None => {}
        }
        match (self.desk.stage, m.kind) {
            (Stage::Starting | Stage::Unlocking, Kind::Ready) => {
                s.locked = false;
                self.desk.stage = Stage::Open;
                self.desk.until = WAIT_FOREVER;
                let uid = s.account.uid;
                self.say(format_args!(
                    "desktop session {number} verified (uid {uid})"
                ));
                self.notify_desktop(Kind::Accepted);
            }
            (Stage::Linking, Kind::Linked | Kind::Refused) if m.serial == self.desk.serial => {
                self.desk.stage = Stage::Open;
                self.desk.until = WAIT_FOREVER;
                if m.kind == Kind::Linked {
                    self.say(format_args!("desktop console access updated"));
                }
                self.notify_desktop(m.kind);
            }
            (Stage::Locking, Kind::Locked) if m.serial == self.desk.serial => {
                self.desk.stage = Stage::Locked;
                self.desk.until = WAIT_FOREVER;
                self.notify_desktop(Kind::Locked);
            }
            (_, Kind::Refused) => {
                self.say(format_args!("desktop component {} unavailable", m.serial));
                self.terminate_desktop();
            }
            _ => self.terminate_desktop(),
        }
    }
}
