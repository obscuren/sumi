//! Supervise the broker from logind. Its job is the authenticated
//! probe's job. Never give it identity authority or a verification path.
use super::*;
use std::os::sumi::{
    handle::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::CommandExt,
};
use std::process::{Child, Command, Stdio};
use sumi_rt::{APP_JOB_RIGHTS, handle_duplicate, quota_create};

pub(crate) const KEY_BROKER: u64 = 6;
pub(super) struct Broker {
    channel: OwnedHandle,
    process: Child,
}
fn own(h: Handle) -> OwnedHandle {
    // SAFETY: only called for newly returned, uniquely owned handles.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}
impl Broker {
    fn raw(&self) -> Handle {
        Handle(self.channel.as_raw_handle())
    }
    fn arm(&self, port: Handle) -> Result<(), Error> {
        wait_async(self.raw(), SIG_READABLE | SIG_PEER_CLOSED, port, KEY_BROKER)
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
        if let Err(e) = channel_write(h, &s.number.to_le_bytes(), &[quota]) {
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
    fn start_broker(&mut self, view: OwnedHandle) -> Result<(), String> {
        let s = self.desk.session.as_mut().ok_or("no session")?;
        let dup = || {
            handle_duplicate(s.job, APP_JOB_RIGHTS)
                .map(own)
                .map_err(|e| format!("job {e:?}"))
        };
        let (a, b) = channel_create().map_err(|e| format!("channel {e:?}"))?;
        let (channel, peer) = (own(a), own(b));
        let account = &s.account;
        let process = Command::new("/boot/bin/appd")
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
            .identity(self.authority.0, account.uid, account.gid, &account.groups)
            .job(dup()?)
            .spawn()
            .map_err(|e| format!("spawn {e}"))?;
        let broker = Broker { channel, process };
        broker.arm(self.port).map_err(|e| format!("watch {e:?}"))?;
        s.broker = Some(broker);
        self.desk.stage = Stage::Starting;
        self.desk.until = deadline_after(12 * SECOND);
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
        match (self.desk.stage, m.kind) {
            (Stage::Starting | Stage::Unlocking, Kind::Ready) => {
                s.locked = false;
                self.desk.stage = Stage::Open;
                self.desk.until = WAIT_FOREVER;
                self.say(format_args!("desktop session {number} verified"));
                self.notify_desktop(Kind::Accepted);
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
