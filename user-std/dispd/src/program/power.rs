//! The power route (phase 9.11 K1c, owner decision 11; `sumi_proto::screen::power`): `privd`
//! hands `dispd` one end of a channel with `ROUTE` on a prompt connection, which only
//! `privd`'s view keeps (A7). On it the greeter's and the lock screen's Shut down… box sends
//! its answer (`ASK`: the fixed action, the typed name, the password) and reads `privd`'s
//! status. Only the stamp that handed the route over is heard on it.

use super::*;
use sumi_proto::screen::power::{ASK, ASK_MAX, Route};
use zeroize::Zeroizing;

pub(super) const KEY: u64 = 9;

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
    /// `ROUTE` on a prompt connection: keeps its one handle as the route (a newer one replaces
    /// an older one; a check under way on the old one is then unavailable). `UNSUPPORTED`
    /// outside the graphical profile, where there is no greeter.
    pub(super) fn attach_power(
        &mut self,
        info: &MsgInfo,
        header: &Header,
        msg: &[u8],
        handles: &[Handle],
    ) -> Option<Reply> {
        let reply = |status| (header.txid != 0).then(|| Reply::status(header, status));
        if !self.graphical {
            close(handles);
            return reply(UNSUPPORTED);
        }
        if handles.len() != Route::HANDLES || Route::decode(msg).is_err() {
            close(handles);
            return reply(BAD_MESSAGE);
        }
        let end = handles[0];
        if wait_async(end, SIG_READABLE | SIG_PEER_CLOSED, self.port, KEY).is_err() {
            close(handles);
            return reply(sumi_proto::UNAVAILABLE);
        }
        if self.power.take().is_some() {
            self.state.power_route_lost(clock_get());
        }
        self.power = Some(Link {
            end,
            owner: info.stamp,
        });
        self.say(format_args!("power route attached"));
        reply(OK)
    }

    fn power_gone(&mut self) {
        self.power = None;
        self.state.power_route_lost(clock_get());
        self.say(format_args!("power route lost"));
    }

    /// The route is readable or closed: `privd`'s answer to the box's ask.
    pub(super) fn power_event(&mut self) {
        let Some(link) = self.power.as_ref() else {
            return;
        };
        let mut b = [0u8; 64];
        let mut info = MsgInfo::default();
        match channel_read(link.end, &mut b, &mut [], &mut info) {
            Ok(()) if info.stamp == link.owner && info.handles == 0 => {
                if let Ok(h) = Header::decode(&b[..(info.bytes as usize).min(b.len())])
                    && h.ordinal == ASK
                {
                    self.state.power_reply(h.txid, h.status, clock_get());
                }
            }
            // Nobody else holds the other end; anything else on it is dropped.
            Ok(()) => {}
            Err(Error::ShouldWait) => {}
            Err(_) => return self.power_gone(),
        }
        if wait_async(link.end, SIG_READABLE | SIG_PEER_CLOSED, self.port, KEY).is_err() {
            self.power_gone();
        }
    }

    /// Sends the Shut down… box's answer, if one waits: unavailable at once with no route.
    pub(super) fn send_power(&mut self) {
        let mut b = Zeroizing::new([0u8; ASK_MAX]);
        let Some((txid, encoded)) = self.state.power_message(&mut b[..]) else {
            return;
        };
        let n = encoded.unwrap_or(0);
        let sent = n != 0
            && self
                .power
                .as_ref()
                .is_some_and(|link| channel_write(link.end, &b[..n], &[]).is_ok());
        if !sent {
            self.state
                .power_reply(txid, sumi_proto::UNAVAILABLE, clock_get());
        }
    }
}
