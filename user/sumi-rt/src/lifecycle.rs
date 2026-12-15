//! The lifecycle channel (shutdown spec §6.2): every child a supervisor starts (`init`,
//! `supervisor`, `devd`; `supervise::start_child`) gets one end of a channel of its own as the
//! start handle `lifecycle`; its supervisor keeps the other. When the system goes down the
//! supervisor writes `sumi_proto::lifecycle::Stop { reason }` on it (`reason` the power
//! action: 1 power off, 2 reboot) and waits for the child to exit, up to its `stop_wait`;
//! a child that does not is killed then. There is no reply: exiting is the answer.
//!
//! A program that wants to stop cleanly takes the handle ([`take`]), watches it on its port
//! under a key of its own ([`watch`]), and on that key's packet reads the `STOP` with
//! [`read_stop`]. A program that never takes it behaves as before: the handle stays in its
//! table, unread, and is closed at its exit.
//!
//! Only readability is watched: a peer-closed `lifecycle` means nothing (when a supervisor
//! ends, killing its job ends its children anyway), and watching it would wake the program
//! for nothing. `std` programs take the handle with `std::os::sumi::startup::take("lifecycle")`
//! (which is what [`take`] does under `std`) and use the same [`watch`] and [`read_stop`].

use alloc::vec;

use sumi_abi::MSG_MAX_HANDLES;
use sumi_proto::header::HEADER_LEN;
use sumi_proto::lifecycle::Stop;

use crate::{Error, Handle, MsgInfo, SIG_READABLE, channel_read, handle_close, wait_async};

/// The bootstrap name of the lifecycle channel's end.
pub const NAME: &str = "lifecycle";

/// The bootstrap `lifecycle` handle until it is taken (0: none). [`bootstrap`](crate::bootstrap)
/// puts it here.
#[cfg(not(feature = "std"))]
pub(crate) static HANDLE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The process's end of its lifecycle channel (bootstrap name `lifecycle`), taken once: `None`
/// after the first call, or if it was started without one (by something other than a
/// supervisor). Also what [`Bootstrap::take("lifecycle")`](crate::Bootstrap::take) returns.
/// Call [`bootstrap`](crate::bootstrap) first.
#[cfg(not(feature = "std"))]
pub fn take() -> Option<Handle> {
    use core::sync::atomic::Ordering;
    // Relaxed: only the handle value passes through it, and the swap gives it to one caller.
    match HANDLE.swap(0, Ordering::Relaxed) {
        0 => None,
        h => Some(Handle(h)),
    }
}

/// Under `std`: the handle `std` kept under `lifecycle` (`std::os::sumi::startup::take`),
/// once.
#[cfg(feature = "std")]
pub fn take() -> Option<Handle> {
    use std::os::sumi::handle::IntoRawHandle;
    std::os::sumi::startup::take(NAME).map(|h| Handle(h.into_raw_handle()))
}

/// Watches `h` (the lifecycle end) on `port` under `key`: one packet once a message is there
/// (at once if one is already queued). One-shot, as every `wait_async`: after a packet that
/// [`read_stop`] found no `STOP` in, call it again.
pub fn watch(h: Handle, port: Handle, key: u64) -> Result<(), Error> {
    wait_async(h, SIG_READABLE, port, key)
}

/// What a program does with the packet of its lifecycle key: [`read_stop`], and if there was
/// no `STOP`, watch again. `Some(reason)` is the `STOP`: do the row of spec §6.5 and exit.
pub fn on_packet(h: Handle, port: Handle, key: u64) -> Option<u8> {
    let stop = read_stop(h);
    if stop.is_none() {
        let _ = watch(h, port, key);
    }
    stop
}

/// Reads every message queued on `h` (the lifecycle end) and returns the reason of the first
/// `STOP` among them; `None` if there is none (nothing queued, or only messages that are not a
/// well-formed `STOP`, which are dropped, with any handles they carried closed). It never
/// waits.
pub fn read_stop(h: Handle) -> Option<u8> {
    let mut found = None;
    loop {
        let mut buf = [0u8; HEADER_LEN + 8];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        let read = match channel_read(h, &mut buf, &mut handles, &mut info) {
            // Too large for `buf`: it stays queued; read it (to drop it) into one that fits.
            Err(Error::Invalid) if info.bytes as usize > buf.len() => {
                let mut big = vec![0u8; info.bytes as usize];
                channel_read(h, &mut big, &mut handles, &mut info).map(|()| None)
            }
            Ok(()) => Ok(Stop::decode(&buf[..(info.bytes as usize).min(buf.len())]).ok()),
            Err(e) => Err(e),
        };
        for &extra in handles.iter().take(info.handles as usize) {
            let _ = handle_close(extra);
        }
        match read {
            Ok(stop) => found = found.or(stop.map(|s| s.reason)),
            // `ShouldWait` (nothing more queued), `PeerClosed` or anything else: done.
            Err(_) => return found,
        }
    }
}
