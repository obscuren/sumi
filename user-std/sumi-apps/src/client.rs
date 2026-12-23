use super::{talk::*, *};
use std::{
    io,
    os::sumi::{
        handle::{AsRawHandle, IntoRawHandle, OwnedHandle},
        startup,
    },
};
use sumi_proto::app::tool::HANDLE;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write,
    deadline_after, wait_one,
};

/// Longer than the longest request that ends well, which takes 150 s in `appd`:
/// - 5 s to look at the file (`opening::TIME`)
/// - 8 s to check the app (`STARTUP`, in `submit`)
/// - 121 s for the user to allow what it needs (`hold` in `authorize`)
/// - 8 s to check it again after that (`STARTUP`, in `current`)
/// - 8 s for it to start and answer (`STARTUP`, `hold` in `reviewed`)
const PATIENCE: u64 = 165_000_000_000;

struct Channel(OwnedHandle);
impl Wire for Channel {
    type File = OwnedHandle;
    fn send(&mut self, b: &[u8], file: Option<OwnedHandle>) -> io::Result<()> {
        let handle = file.as_ref().map(|f| Handle(f.as_raw_handle()));
        channel_write(Handle(self.0.as_raw_handle()), b, handle.as_slice())
            .map_err(|_| io::Error::other("the request could not be sent"))?;
        // The message took it along.
        let _ = file.map(IntoRawHandle::into_raw_handle);
        Ok(())
    }
    fn receive(&mut self, max: usize, wait: bool) -> io::Result<Vec<u8>> {
        let h = Handle(self.0.as_raw_handle());
        // At 0 it only looks.
        let until = if wait { deadline_after(PATIENCE) } else { 0 };
        wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, until).map_err(|e| match e {
            Error::TimedOut if !wait => io::ErrorKind::WouldBlock,
            _ => io::ErrorKind::TimedOut,
        })?;
        let mut b = vec![0; max];
        let mut info = MsgInfo::default();
        // An answer has no handles, and one that has is not read.
        channel_read(h, &mut b, &mut [], &mut info).map_err(|_| io::ErrorKind::BrokenPipe)?;
        b.truncate(info.bytes as usize);
        Ok(b)
    }
}

/// The program's connection to `appd`.
pub struct Client(Talk<Channel>);
impl Client {
    /// None if no Suzuri window's shell started this program, or if it was
    /// already taken.
    pub fn take() -> Option<Self> {
        startup::take(HANDLE).map(|h| Self(Talk::new(Channel(h))))
    }
    /// Open `file` in an app. An error means that nothing was asked. Later requests
    /// can still work, unless it is `NotConnected`: `appd` is gone. Without a clear
    /// answer the result is [`Answer::Uncertain`], and later requests fail.
    /// They also fail after an [`Answer::Busy`] that means too many connections.
    /// After one that means too many files at once, they can work again.
    pub fn open(&mut self, file: OwnedHandle, request: File<'_>) -> io::Result<Answer> {
        self.0.open(file, request)
    }
    /// Start an app without a file. An app that runs only once is shown if it
    /// runs already.
    pub fn start(&mut self, app: App<'_>) -> io::Result<Answer> {
        self.0.start(app)
    }
}
