//! Sumi-specific extensions to the primitives in the `std::ffi` module: an `OsStr` is bytes,
//! as on Unix (the same traits, from the same file).

#[path = "../unix/ffi/os_str.rs"]
mod os_str;

pub use self::os_str::{OsStrExt, OsStringExt};
