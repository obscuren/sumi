//! A handle the `std` port owns: closed when dropped. And [`duplicate`], a second handle with
//! the same rights.

use sumi_abi::rights;
use sumi_sys::{Error, Handle};

/// A handle (a value in this process's handle table) that is closed on drop.
#[derive(Debug)]
pub struct OwnedHandle(u64);

impl OwnedHandle {
    /// Takes ownership of the handle `raw`, which nothing else may close.
    pub fn from_raw(raw: u64) -> OwnedHandle {
        OwnedHandle(raw)
    }

    /// The handle's value; it stays owned.
    pub fn raw(&self) -> u64 {
        self.0
    }

    /// The handle's value; the caller owns it from now on.
    pub fn into_raw(self) -> u64 {
        let raw = self.0;
        crate::mem::forget(self);
        raw
    }

    /// The handle for `sumi-sys`'s calls.
    pub(crate) fn sys(&self) -> Handle {
        Handle(self.0)
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // Closing can only fail for a handle that was not ours: nothing to do then.
        let _ = sumi_sys::handle_close(Handle(self.0));
    }
}

/// A new handle to the object of `h` with the rights `h` has (`h` needs `DUPLICATE`). The
/// kernel does not say which rights a handle holds and a duplicate may only ask for a subset,
/// so each right is tried alone first (one duplicate made and closed per right `h` holds).
pub(crate) fn duplicate(h: Handle) -> Result<OwnedHandle, Error> {
    let mut held = 0;
    // One step per defined right (13).
    for bit in 0..rights::ALL.count_ones() {
        let right = 1u32 << bit;
        if let Ok(probe) = sumi_sys::handle_duplicate(h, right) {
            let _ = sumi_sys::handle_close(probe);
            held |= right;
        }
    }
    sumi_sys::handle_duplicate(h, held).map(|d| OwnedHandle(d.0))
}
