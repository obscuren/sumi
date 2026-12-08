//! Handles a program owns: [`OwnedHandle`] closes its handle when dropped; [`RawHandle`] is a
//! handle's value in the process's handle table, for the system call wrappers (`sumi-sys`).

use crate::fmt;
use crate::sys::AsInner;
use crate::sys::handle as imp;

/// A handle's value in this process's handle table (`sumi_abi::Handle`'s).
pub type RawHandle = u64;

/// A handle this program owns: closed when dropped.
pub struct OwnedHandle(imp::OwnedHandle);

impl OwnedHandle {
    pub(crate) fn from_inner(inner: imp::OwnedHandle) -> OwnedHandle {
        OwnedHandle(inner)
    }

    pub(crate) fn into_inner(self) -> imp::OwnedHandle {
        self.0
    }
}

impl fmt::Debug for OwnedHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OwnedHandle").field(&self.0.raw()).finish()
    }
}

/// Gives the raw value of a handle, which stays owned where it is.
pub trait AsRawHandle {
    fn as_raw_handle(&self) -> RawHandle;
}

/// Makes an owner of a raw handle.
pub trait FromRawHandle {
    /// Takes ownership of `raw`.
    ///
    /// # Safety
    /// `raw` must be a handle of this process that nothing else owns or will close: the new
    /// owner closes it.
    unsafe fn from_raw_handle(raw: RawHandle) -> Self;
}

/// Gives up ownership of a handle: the caller closes it from now on.
pub trait IntoRawHandle {
    fn into_raw_handle(self) -> RawHandle;
}

impl AsRawHandle for OwnedHandle {
    fn as_raw_handle(&self) -> RawHandle {
        self.0.raw()
    }
}

impl FromRawHandle for OwnedHandle {
    unsafe fn from_raw_handle(raw: RawHandle) -> OwnedHandle {
        OwnedHandle(imp::OwnedHandle::from_raw(raw))
    }
}

impl IntoRawHandle for OwnedHandle {
    fn into_raw_handle(self) -> RawHandle {
        self.0.into_raw()
    }
}

/// A pipe end's stream handle (it stays the pipe's).
impl AsRawHandle for crate::io::PipeReader {
    fn as_raw_handle(&self) -> RawHandle {
        self.0.raw()
    }
}

impl AsRawHandle for crate::io::PipeWriter {
    fn as_raw_handle(&self) -> RawHandle {
        self.0.raw()
    }
}

/// The kept end of a child's piped stream (it stays the `ChildStd*`'s).
impl AsRawHandle for crate::process::ChildStdin {
    fn as_raw_handle(&self) -> RawHandle {
        self.as_inner().raw()
    }
}

impl AsRawHandle for crate::process::ChildStdout {
    fn as_raw_handle(&self) -> RawHandle {
        self.as_inner().raw()
    }
}

impl AsRawHandle for crate::process::ChildStderr {
    fn as_raw_handle(&self) -> RawHandle {
        self.as_inner().raw()
    }
}
