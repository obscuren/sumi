//! Sumi-specific extensions (unstable, feature `sumi_ext`; consoles spec §11.2, §12.4, §15).
//!
//! - [`ffi`]: Sumi's strings of the system (arguments, environment, paths) are bytes, as on
//!   Unix.
//! - [`handle`]: handles a program owns ([`handle::OwnedHandle`], closed on drop) and their raw
//!   values.
//! - [`startup`]: the handles the process was started with, by name.
//! - [`ns`]: opening paths through `std`'s own namespace client.
//! - [`net`]: binding a socket with a listen grant the program holds.
//! - [`fs`]: a file's mode, owner, group and time; setting its time to now.
//! - [`log`]: writing a line to the system log through `debug_log`.
//! - [`interrupt`]: handling Ctrl+C (`ctl`'s `Interrupt`) instead of being killed.
//! - [`process`]: passing a child extra handles, or another job, and reaching its `ctl`.
//! - [`terminal`]: the console terminal: which streams are the console's, its size, the job's
//!   modes, key input, events.
//! - [`thread`]: where the calling thread's stack lies.

#![unstable(feature = "sumi_ext", issue = "none")]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod ffi;
pub mod fs;
pub mod handle;
pub mod interrupt;
pub mod log;
pub mod net;
pub mod ns;
pub mod process;
pub mod startup;
pub mod terminal;
pub mod thread;

/// A prelude for conveniently writing platform-specific code.
pub mod prelude {
    #[doc(no_inline)]
    pub use super::ffi::{OsStrExt, OsStringExt};
    #[doc(no_inline)]
    pub use super::fs::{DirBuilderExt, FileExt, MetadataExt, PermissionsExt};
    #[doc(no_inline)]
    pub use super::handle::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle, RawHandle};
    #[doc(no_inline)]
    pub use super::net::{TcpListenerExt, UdpSocketExt};
    #[doc(no_inline)]
    pub use super::process::{ChildExt, CommandExt};
}
