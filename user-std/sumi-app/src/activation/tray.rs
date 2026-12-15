//! Acknowledgements use a fresh endpoint. A concurrent lifecycle
//! delivery stays queued on its original application connection.
use super::*;
use std::os::sumi::handle::IntoRawHandle;
pub use sumi_exchange::tray::Item;
use sumi_exchange::tray::{MAX, Message};
impl Connection {
    pub fn publish_tray_item(&self, item: Item, until: u64) -> Result<(), Error> {
        self.update_tray(Message::Post(item), until)
    }
    pub fn remove_tray_item(&self, key: u32, until: u64) -> Result<(), Error> {
        self.update_tray(Message::Remove(key), until)
    }
    fn update_tray(&self, message: Message, until: u64) -> Result<(), Error> {
        if !self.registered {
            return Err(Error::Invalid);
        }
        let b = message.encode().map_err(|_| Error::Invalid)?;
        let (a, c) = sumi_rt::channel_create()?;
        // SAFETY: both endpoints are fresh and owned until transferred.
        let (local, remote) = unsafe {
            (
                OwnedHandle::from_raw_handle(a.0),
                OwnedHandle::from_raw_handle(c.0),
            )
        };
        channel_write(self.handle(), &b, &[c])?;
        let _ = remote.into_raw_handle();
        wait_one(a, SIG_READABLE | SIG_PEER_CLOSED, until)?;
        let mut buf = [0; MAX];
        let mut info = MsgInfo::default();
        channel_read(a, &mut buf, &mut [], &mut info)?;
        drop(local);
        if info.stamp != self.broker {
            return Err(Error::AccessDenied);
        }
        match Message::decode(&buf[..info.bytes as usize]) {
            Ok(Message::Ack(true)) => Ok(()),
            Ok(Message::Ack(false)) => Err(Error::ShouldWait),
            _ => Err(Error::Invalid),
        }
    }
}
