//! Acknowledgements use a fresh endpoint. A concurrent lifecycle
//! delivery stays queued on its original application connection.
use super::*;
use std::os::sumi::handle::IntoRawHandle;
pub use sumi_exchange::notice::Notice;
pub use sumi_exchange::tray::Item;
use sumi_exchange::tray::{MAX, Message};
impl Connection {
    pub fn publish_tray_item(&self, item: Item, until: u64) -> Result<(), Error> {
        self.update_tray(Message::Post(item), until)
    }
    /// Elect to stay after closing the final window. The broker checks
    /// the live item and the application's background and quit contracts.
    pub fn stay_after_last_window<E>(
        &self,
        d: &mut Dispatcher<E>,
        key: u32,
        until: u64,
    ) -> Result<(), Error> {
        if d.target.instance != Some(self.instance) || d.phase != Phase::Ready {
            return Err(Error::Invalid);
        }
        self.update_tray(Message::Stay(key), until)?;
        self.presence.set(Some(key));
        d.presence = Some(Rc::downgrade(&self.presence));
        Ok(())
    }
    pub fn remove_tray_item(&self, key: u32, until: u64) -> Result<(), Error> {
        if self.presence.get() == Some(key) {
            self.presence.set(None)
        }
        self.update_tray(Message::Remove(key), until)
    }
    pub fn post_notice(&self, notice: Notice, until: u64) -> Result<(), Error> {
        let b = sumi_exchange::notice::Message::Post(notice)
            .encode()
            .map_err(|_| Error::Invalid)?;
        self.publish(&b, until)
    }
    pub fn withdraw_notice(&self, key: u32, until: u64) -> Result<(), Error> {
        let b = sumi_exchange::notice::Message::Withdraw(key)
            .encode()
            .map_err(|_| Error::Invalid)?;
        self.publish(&b, until)
    }
    fn update_tray(&self, message: Message, until: u64) -> Result<(), Error> {
        self.publish(&message.encode().map_err(|_| Error::Invalid)?, until)
    }
    fn publish(&self, b: &[u8], until: u64) -> Result<(), Error> {
        if !self.registered {
            return Err(Error::Invalid);
        }

        let (a, c) = sumi_rt::channel_create()?;
        // SAFETY: both endpoints are fresh and owned until transferred.
        let (local, remote) = unsafe {
            (
                OwnedHandle::from_raw_handle(a.0),
                OwnedHandle::from_raw_handle(c.0),
            )
        };
        channel_write(self.handle(), b, &[c])?;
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
