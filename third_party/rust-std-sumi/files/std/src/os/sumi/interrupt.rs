//! Handling Ctrl+C (consoles spec §12.4): a program that calls [`on_interrupt`] tells its
//! starter on `ctl` that it handles interrupts (`HandlesInterrupts`) and gets each `Interrupt`
//! as a call of its function. Without it a program is simply killed on Ctrl+C, so most
//! programs need nothing.

use sumi_proto::ctl::Message;
use sumi_proto::header::HEADER_LEN;
use sumi_sys::{Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER};

use crate::io;
use crate::sys::handle::OwnedHandle;
use crate::sys::{error, startup};

/// Takes the process's `ctl` channel, sends `HandlesInterrupts` on it, and starts a thread that
/// calls `f` for each `Interrupt` read from it, until the starter closes it. Messages that are
/// not `ctl` messages (untrusted bytes) are dropped, as are any handles they carry.
///
/// `NotFound` if the process has no `ctl` (it was started without one, or it was taken, by an
/// earlier call or by `startup::take`). If the thread cannot be started, the error is returned
/// and `ctl` is closed: the starter then sees its end closed and kills on Ctrl+C.
pub fn on_interrupt(f: impl Fn() + Send + 'static) -> io::Result<()> {
    let ctl = startup::take(b"ctl").ok_or(io::const_error!(
        io::ErrorKind::NotFound,
        "the process has no `ctl` channel",
    ))?;
    let mut msg = [0u8; HEADER_LEN];
    let n = Message::HandlesInterrupts
        .encode(&mut msg)
        .map_err(crate::sys::ns::status_error)?;
    sumi_sys::channel_write(ctl.sys(), &msg[..n], &[]).map_err(error)?;
    crate::thread::Builder::new()
        .name("interrupts".into())
        .spawn(move || listen(ctl, f))?;
    Ok(())
}

/// Calls `f` for each `Interrupt` on `ctl` until the starter closes it.
fn listen(ctl: OwnedHandle, f: impl Fn()) {
    let mut buf = [0u8; HEADER_LEN];
    let mut handles = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
    loop {
        let mut info = MsgInfo::default();
        match sumi_sys::channel_read(ctl.sys(), &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                for &h in &handles[..(info.handles as usize).min(handles.len())] {
                    let _ = sumi_sys::handle_close(h);
                }
                let len = (info.bytes as usize).min(buf.len());
                if Message::decode(&buf[..len]) == Ok(Message::Interrupt) {
                    f();
                }
            }
            Err(Error::ShouldWait) => {
                if sumi_sys::wait_one(ctl.sys(), SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
                    .is_err()
                {
                    return;
                }
            }
            // Too large for any `ctl` message: read it into a buffer of its size and drop it.
            Err(Error::Invalid) => {
                let mut big = vec![0u8; (info.bytes as usize).min(sumi_abi::MSG_MAX_BYTES)];
                let mut read = MsgInfo::default();
                if sumi_sys::channel_read(ctl.sys(), &mut big, &mut handles, &mut read).is_err() {
                    return;
                }
                for &h in &handles[..(read.handles as usize).min(handles.len())] {
                    let _ = sumi_sys::handle_close(h);
                }
            }
            // `PeerClosed`: the starter is gone; nothing more will come.
            Err(_) => return,
        }
    }
}
