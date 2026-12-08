//! A handle the `std` port owns: closed when dropped.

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
    pub fn sys(&self) -> sumi_sys::Handle {
        sumi_sys::Handle(self.0)
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // Closing can only fail for a handle that was not ours: nothing to do then.
        let _ = sumi_sys::handle_close(sumi_sys::Handle(self.0));
    }
}
