use super::{talk::*, *};
use std::{
    io,
    os::sumi::{
        handle::{AsRawHandle, IntoRawHandle, OwnedHandle},
        startup,
    },
};
use sumi_exchange::open::PATIENCE;
use sumi_proto::app::tool::HANDLE;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write,
    deadline_after, wait_one,
};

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
    /// For `appd`'s disposable boot, whose test issuer has had requests on this channel already.
    /// `serial` is that of the last one.
    #[doc(hidden)]
    pub fn after(channel: OwnedHandle, serial: u64) -> Self {
        Self(Talk::after(Channel(channel), serial))
    }
    /// Open `file` in an app. An error means that nothing was asked. Later requests
    /// can still work, unless it is `NotConnected`: this connection cannot be used any
    /// more, because `appd` closed it or an answer was not clear. Without a clear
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

    /// The apps that run, in the order of their numbers. For this and all that follows, an
    /// answer that is no success is a [`Refused`] error.
    pub fn running(&mut self) -> io::Result<Vec<Running>> {
        self.0.running()
    }
    /// What the app can do for the user, beside being shown and quit.
    pub fn describe(&mut self, app: &Target) -> io::Result<Vec<Method>> {
        self.0.describe(app)
    }
    /// Have the app do `action`, and give its result, if it has one. After
    /// [`ResultCode::Uncertain`] or [`UNCLEAR`](crate::UNCLEAR) it may or may not have done it,
    /// so do not send it again.
    pub fn send(
        &mut self,
        app: &Target,
        action: &str,
        values: &[Value],
    ) -> io::Result<Option<Value>> {
        self.0.send(app, action, values)
    }
    /// Show the app's window.
    pub fn activate(&mut self, app: &Target) -> io::Result<()> {
        self.0.activate(app)
    }
    /// Ask the app to quit. It may still ask the user about unsaved text.
    pub fn quit(&mut self, app: &Target) -> io::Result<()> {
        self.0.quit(app)
    }

    /// Every app that the desktop knows, with its rights, also one that has none. An app that was
    /// just copied may not be there yet, and one whose bundle is broken neither.
    pub fn rights(&mut self) -> io::Result<Vec<Rights>> {
        self.0.rights()
    }
    /// Forget what the user decided about `right`, one of [`RIGHTS`], or about all of them, and
    /// end it at once if the app has it now. The app is the one that [`Client::rights`] found
    /// there last. If another has taken its place, the error is a [`Refused`] with
    /// [`ResultCode::Stale`], and nothing is reset. After [`UNCLEAR`](crate::UNCLEAR) it may or
    /// may not be reset.
    pub fn reset(&mut self, app: &Place, right: Option<&str>) -> io::Result<()> {
        self.0.reset(app, right)
    }
}
