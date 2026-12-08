//! Sumi-specific extensions (unstable, feature `sumi_ext`). Sumi's strings of the system
//! (arguments, environment, paths) are bytes, as on Unix: [`ffi`] converts.

#![unstable(feature = "sumi_ext", issue = "none")]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod ffi;

/// A prelude for conveniently writing platform-specific code.
pub mod prelude {
    #[doc(no_inline)]
    pub use super::ffi::{OsStrExt, OsStringExt};
}
