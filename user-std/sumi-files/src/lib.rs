//! Files and folders for a program that shows them to a person, without a window.
//!
//! What is on a disk is somebody else's. A name can hold anything but `/` and NUL, and an entry
//! can go at any moment. So nothing here takes a name for a text that can be shown as it is
//! ([`name::shown`]), or an entry for one that is still there.
//!
//! Names and paths are private: nothing in this crate logs them.

#[cfg(any(test, target_os = "sumi"))]
pub mod clone;
pub mod disk;
pub mod list;
pub mod name;
pub mod place;
pub mod watch;
pub mod work;
