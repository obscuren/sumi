//! appd's activation endpoint and the window share one main-thread wait port.
use super::{Dispatcher, Handle, Launch, Result, Window, Wire};
use crate::activation::Activation;
use core::ops::ControlFlow;
use sumi_proto::{
    BAD_MESSAGE, Header, Stamp,
    app::{
        Packet, SIZE,
        termination::{Message, TERMINATION},
    },
    from_error,
};
use sumi_rt::{
    MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, channel_read, channel_write,
    deadline_after, handle_close, port_create, wait_async, wait_one,
};

pub(super) struct Owned(pub Handle);
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}
const WINDOW: u64 = 1;
const APPLICATION: u64 = 2;

pub(super) struct Broker {
    endpoint: Owned,
    port: Owned,
    activation: Activation,
    window_armed: bool,
}
fn read(h: Handle, bytes: &mut [u8; SIZE]) -> Result<(Stamp, &[u8])> {
    let mut info = MsgInfo::default();
    channel_read(h, bytes, &mut [], &mut info).map_err(from_error)?;
    Ok((info.stamp, &bytes[..info.bytes as usize]))
}
impl Broker {
    pub fn start(endpoint: Owned) -> Result<(Self, Launch)> {
        wait_one(
            endpoint.0,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(10_000_000_000),
        )
        .map_err(from_error)?;
        let mut bytes = [0; SIZE];
        let (sender, data) = read(endpoint.0, &mut bytes)?;
        let (activation, reason) = Activation::start(sender, Packet::decode(data, 0)?)?;
        let launch = Launch {
            reason,
            instance: Some(activation.instance),
            generation: 0,
            window: 0,
        };
        Ok((
            Self {
                endpoint,
                port: Owned(port_create().map_err(from_error)?),
                activation,
                window_armed: false,
            },
            launch,
        ))
    }
    fn arm(&self) -> Result<()> {
        wait_async(
            self.endpoint.0,
            SIG_READABLE | SIG_PEER_CLOSED,
            self.port.0,
            APPLICATION,
        )
        .map_err(from_error)
    }
    fn send(&self, packet: Packet) -> Result<()> {
        let mut bytes = [0; SIZE];
        let n = packet.encode(&mut bytes)?;
        channel_write(self.endpoint.0, &bytes[..n], &[]).map_err(from_error)
    }
    pub fn register(&self) -> Result<()> {
        self.arm()?;
        self.send(self.activation.ready())
    }
    fn receive(&mut self, app: &mut Dispatcher<()>) -> Result<()> {
        let mut bytes = [0; SIZE];
        let (sender, data) = read(self.endpoint.0, &mut bytes)?;
        if Header::decode(data)?.ordinal == TERMINATION {
            if sender != self.activation.broker || !app.session_message(Message::decode(data, 0)?) {
                return Err(BAD_MESSAGE);
            }
        } else {
            let (reply, quit) = self.activation.deliver(sender, Packet::decode(data, 0)?)?;
            self.send(reply)?;
            if quit {
                app.quit()
            }
        }
        self.arm()
    }
    /// Continue dispatch after consuming broker work, even for a nonblocking poll.
    pub fn next(
        &mut self,
        window: &mut Window,
        app: &mut Dispatcher<()>,
        wait: bool,
    ) -> Result<ControlFlow<Option<Wire>>> {
        while let Some(vote) = app.take_vote() {
            let mut bytes = [0; SIZE];
            let n = vote.encode(&mut bytes)?;
            channel_write(self.endpoint.0, &bytes[..n], &[]).map_err(from_error)?;
        }
        loop {
            if let Some(event) = window.poll()? {
                return Ok(ControlFlow::Break(Some(event)));
            }
            if !self.window_armed {
                window.arm(self.port.0, WINDOW)?;
                self.window_armed = true;
            }
            let deadline = if wait { WAIT_FOREVER } else { 0 };
            match window.wait_port(self.port.0, deadline) {
                Ok(Some(q)) if q.key == WINDOW => self.window_armed = false,
                Ok(Some(q)) if q.key == APPLICATION => {
                    self.receive(app)?;
                    return Ok(ControlFlow::Continue(()));
                }
                Ok(Some(_)) => return Err(BAD_MESSAGE),
                // The window owes a picture: poll it again.
                Ok(None) if wait => (),
                Ok(None) => return Ok(ControlFlow::Break(None)),
                Err(e) => return Err(from_error(e)),
            }
        }
    }
}
