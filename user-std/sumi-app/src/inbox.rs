//! A single kernel port wakes the main thread for window readiness
//! and owned worker completions. A port packet never contains a pointer.
use std::sync::{
    Arc,
    mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
};
use sumi_rt::{Error, Handle, Packet, handle_close, port_create, port_queue, port_wait};
const POST: u64 = u64::MAX;
struct Owned(Handle);
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}
pub struct Inbox<T> {
    port: Arc<Owned>,
    rx: Receiver<T>,
}
pub struct Sender<T> {
    port: Arc<Owned>,
    tx: SyncSender<T>,
}
pub enum Wake<T> {
    Ready(u64),
    Message(T),
}
impl<T> Inbox<T> {
    pub fn new() -> Result<(Self, Sender<T>), Error> {
        let port = Arc::new(Owned(port_create()?));
        let (tx, rx) = sync_channel(32);
        Ok((
            Self {
                port: port.clone(),
                rx,
            },
            Sender { port, tx },
        ))
    }
    pub fn port(&self) -> Handle {
        self.port.0
    }
    pub fn wait(&self, until: u64) -> Result<Wake<T>, Error> {
        loop {
            if let Ok(t) = self.rx.try_recv() {
                return Ok(Wake::Message(t));
            }
            let p = port_wait(self.port(), until)?;
            if p.key != POST {
                return Ok(Wake::Ready(p.key));
            }
        }
    }
}
impl<T: Send> Sender<T> {
    pub fn send(&self, t: T) -> Result<(), Error> {
        self.tx.try_send(t).map_err(|e| match e {
            TrySendError::Full(_) => Error::ShouldWait,
            TrySendError::Disconnected(_) => Error::PeerClosed,
        })?;
        let packet = Packet {
            key: POST,
            kind: sumi_abi::PACKET_USER,
            reserved: 0,
            data: [0; 4],
        };
        match port_queue(self.port.0, &packet) {
            Err(Error::ShouldWait) => Ok(()),
            r => r,
        }
    }
}
