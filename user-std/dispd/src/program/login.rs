//! The protected marks endpoint is already private to logind.
//! Each new login-service incarnation supplies a fresh duplex route.
use super::*;
use sumi_proto::screen::login::{CAP, Kind, Message};
use zeroize::Zeroizing;
pub(super) const KEY: u64 = 6;

pub(super) struct Link {
    end: Handle,
    owner: sumi_proto::Stamp,
}
impl Drop for Link {
    fn drop(&mut self) {
        close(&[self.end]);
    }
}
impl Display {
    pub(super) fn attach_login(&mut self, info: &MsgInfo, msg: &[u8], handles: &[Handle]) {
        if !self.graphical
            || self.login.is_some()
            || !Message::decode(msg, handles.len()).is_ok_and(|m| m.kind == Kind::Attach)
        {
            close(handles);
            return;
        }
        let end = handles[0];
        if wait_async(end, SIG_READABLE | SIG_PEER_CLOSED, self.port, KEY).is_err() {
            close(handles);
            return;
        }
        self.login = Some(Link {
            end,
            owner: info.stamp,
        });
        self.state.require_login();
        self.say(format_args!("login service attached"));
    }
    fn login_gone(&mut self) {
        self.state.login_service_gone();
        self.login = None;
        self.state.require_login();
        self.say(format_args!("login service disconnected"));
    }
    pub(super) fn login_event(&mut self) {
        let Some(link) = self.login.as_ref() else {
            return;
        };
        let mut b = Zeroizing::new([0; CAP]);
        let mut info = MsgInfo::default();
        match channel_read(link.end, &mut b[..], &mut [], &mut info) {
            Ok(()) if info.stamp == link.owner && info.handles == 0 => {
                let Ok(m) = Message::decode(&b[..info.bytes as usize], 0) else {
                    return self.login_gone();
                };
                if m.kind == Kind::Accepted && self.countdown.is_some() {
                    self.send_countdown();
                }
                // KuraFS 6M-3b-2: `Setup` is the login service ready too, with no login yet.
                let ready = matches!(m.kind, Kind::Ready | Kind::TrialReady | Kind::Setup);
                match self.state.login_reply(m) {
                    Ok(true) if ready => self.state.login_service_ready(clock_get()),
                    Ok(_) => (),
                    Err(_) => return self.login_gone(),
                }
            }
            Err(Error::ShouldWait) => return,
            _ => return self.login_gone(),
        }
        if wait_async(link.end, SIG_READABLE | SIG_PEER_CLOSED, self.port, KEY).is_err() {
            self.login_gone();
        }
    }
    /// Relay only the action and deadline, never the administrator's text.
    /// The panel owns its clock even while the trusted console row is hidden.
    pub(super) fn send_countdown(&self) {
        use sumi_proto::{power::*, screen::*};
        let Some(link) = &self.login else { return };
        let mut b = [0; 64];
        let n = match self.countdown {
            Some(c) => Notice {
                kind: NOTICE_SCHEDULED,
                action: if c.reboot {
                    ACTION_REBOOT
                } else {
                    ACTION_POWER_OFF
                },
                deadline_ns: c.deadline,
                message: "",
            },
            None => Notice {
                kind: NOTICE_CANCELLED,
                action: ACTION_POWER_OFF,
                deadline_ns: 0,
                message: "",
            },
        };
        if let Ok(len) = n.encode(&mut b) {
            let _ = channel_write(link.end, &b[..len], &[]);
        }
    }
    pub(super) fn send_login(&mut self) {
        if let Some(link) = self.login.as_ref() {
            let mut b = Zeroizing::new([0; CAP]);
            match self.state.login_message(&mut b) {
                Ok(Some(n)) => {
                    if channel_write(link.end, &b[..n], &[]).is_err() {
                        self.login_gone();
                    }
                }
                Ok(None) => {}
                Err(_) => self.login_gone(),
            }
        }
    }
    pub(super) fn paint_login(&mut self) {
        let Some(form) = self.state.form() else {
            return;
        };
        let phase = form.phase;
        if dispd::login::draw(
            &form,
            &self.settings.hostname,
            &mut self.text,
            self.format,
            self.fb,
            self.info.stride as usize,
            self.width,
            self.info.height,
        ) {
            self.output.full();
            // Phase 9.11 K1c: the Shut down… box's rim (the row draws its band's part).
            if self.greeter_power() {
                self.rim(0..self.height);
            }
            self.state.login_drawn();
            self.login_pending = self.state.desktop_state().map(|s| (s.epoch, phase));
            self.row();
        } else {
            self.clear();
            self.row();
        }
    }
}
