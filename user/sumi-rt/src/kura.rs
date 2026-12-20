//! Fetch or acknowledge a private owner notice. No UID argument. And
//! [`Follow`]: the session's immediate storage alerts (`ALERT`, 6I-11c).
use crate::{Handle, call, clock_get, handle_close, ns};
use sumi_proto::{
    BAD_MESSAGE, OK, Status, dir, from_error,
    header::Header,
    kura::{
        self, ALERT, Notice, Op, Page, PoolState, Request, Row, Wait, Wake,
        alert::follow::{self, Link},
    },
};
pub fn notice(view: Handle, id: u64, until: u64) -> Result<Option<Notice>, Status> {
    let mut msg = [0; 64];
    let len = Notice {
        id,
        kind: 0,
        ..Default::default()
    }
    .encode(&mut msg)?;
    let input = msg.get_mut(..len).ok_or(BAD_MESSAGE)?;
    let (h, _) = ns::open(view, "/home", dir::DIRECTORY, until)?;
    let mut b = [0; 256];
    let result = call(h, input, &[], &mut b, &mut [], until);
    let _ = handle_close(h);
    let info = result.map_err(from_error)?;
    let bytes = b.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
    let header = Header::decode(bytes)?;
    if header.txid != Header::decode(input)?.txid || header.flags != 0 || info.handles != 0 {
        return Err(BAD_MESSAGE);
    }
    let n = Notice::decode(bytes)?;
    if n.id == 0 && n.kind == 0 {
        return Ok(None);
    }
    if n.kind == 0 || id != 0 {
        return Err(BAD_MESSAGE);
    }
    Ok(Some(n))
}

/// The caller's alerts, on a /home connection of its own (see
/// [`sumi_proto::kura::alert::follow`]). One thread at a time.
pub type Follow = follow::Follow<Home>;
pub use follow::{Event, state_text};

/// A [`Follow`] for the session that owns `view`, which it keeps (and
/// closes when dropped) to open /home again after a failure.
pub fn follow(view: Handle) -> Follow {
    Follow::new(Home { view, home: None })
}

/// The real [`Link`]: the caller's own stamped /home connection.
pub struct Home {
    view: Handle,
    home: Option<Handle>,
}
impl Drop for Home {
    fn drop(&mut self) {
        self.close();
        let _ = handle_close(self.view);
    }
}
impl Home {
    /// One request on the open connection; the reply's bytes.
    fn ask<'b>(
        &self,
        input: &mut [u8],
        output: &'b mut [u8],
        ordinal: u32,
        until: u64,
    ) -> Result<&'b [u8], Status> {
        let h = self.home.ok_or(sumi_proto::UNAVAILABLE)?;
        let info = call(h, input, &[], output, &mut [], until).map_err(from_error)?;
        let b = output.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
        let header = Header::decode(b)?;
        if header.ordinal != ordinal
            || header.flags != 0
            || header.txid != Header::decode(input)?.txid
            || info.handles != 0
        {
            return Err(BAD_MESSAGE);
        }
        if header.status != OK {
            return Err(header.status);
        }
        Ok(b)
    }
}
impl Link for Home {
    fn open(&mut self, until: u64) -> Result<(), Status> {
        let (h, _) = ns::open(self.view, "/home", dir::DIRECTORY, until)?;
        self.home = Some(h);
        Ok(())
    }
    fn close(&mut self) {
        if let Some(h) = self.home.take() {
            let _ = handle_close(h);
        }
    }
    fn wait(&mut self, wait: &Wait, until: u64) -> Result<Wake, Status> {
        let mut m = [0; kura::alert::MAX];
        let n = wait.encode(&mut m)?;
        let mut out = [0; kura::alert::MAX];
        Wake::decode(self.ask(&mut m[..n], &mut out, ALERT, until)?)
    }
    fn health(&mut self, until: u64) -> Result<PoolState, Status> {
        let mut m = [0; kura::MAX];
        let n = Request::new(Op::Health).encode(&mut m)?;
        let mut out = [0; kura::MAX];
        match Page::decode(self.ask(&mut m[..n], &mut out, kura::MANAGE, until)?)?.row {
            Row::Health { state, .. } => Ok(state),
            _ => Err(BAD_MESSAGE),
        }
    }
    fn now(&self) -> u64 {
        clock_get()
    }
    fn sleep(&mut self, at: u64) {
        crate::supervise::sleep(at.saturating_sub(clock_get()));
    }
}
