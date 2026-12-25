//! The calls to a file service that change something, as a trait, so that a test can have its own
//! disk: one that is full, that stops in the middle, or that somebody else changes meanwhile.
#[cfg(not(target_os = "sumi"))]
mod host;
#[cfg(any(test, feature = "memory"))]
#[allow(clippy::new_without_default)] // Only tests make one.
pub mod memory;
#[cfg(target_os = "sumi")]
mod service;

#[cfg(not(target_os = "sumi"))]
pub use host::Volumes;
#[cfg(target_os = "sumi")]
pub use service::Volumes;

use crate::{
    list::{Kind, Meta, Trouble},
    place::Place,
};
use std::sync::atomic::AtomicBool;

/// All volumes that this user can reach, each under its place.
///
/// No call follows a link: it is about the link itself. No call replaces anything: one that gives
/// a name answers [`Trouble::Exists`] if something has it, whatever that is, and leaves it alone.
/// The service decides that in one step with the giving, as nobody else can.
///
/// After [`Trouble::NotAnswered`] and [`Trouble::Damaged`] nobody knows whether something was
/// changed. After any other trouble no name was given and nothing went.
pub trait Disk {
    /// The folder of this user.
    fn home(&self) -> &Place;
    /// A number that nobody had before, as far as chance allows: from the system's random source.
    /// Without one it fails, and nothing takes its place.
    fn random(&self) -> Result<u64, Trouble>;
    fn look(&self, at: &Place) -> Result<(Kind, Meta), Trouble>;
    /// Tells `each` the names in the folder `at`, in no order, until it says `false`. There can be
    /// very many, so nobody collects them here. `Ok` means that all were told, or that `each` had
    /// enough.
    fn names(&self, at: &Place, each: &mut dyn FnMut(&str) -> bool) -> Result<(), Trouble>;
    fn make_folder(&self, at: &Place, mode: u16) -> Result<(), Trouble>;
    /// Copies what is in the file `from` to the new file `to`, which only this user can read until
    /// it gets its mode. `moved` hears how many bytes came to it since the last time. If it fails,
    /// the new file is taken away again, if that can be.
    fn copy_file(
        &self,
        from: &Place,
        to: &Place,
        cancel: &AtomicBool,
        moved: &mut dyn FnMut(u64),
    ) -> Result<(), Trouble>;
    /// [`Trouble::NotPossible`] where the service has no links.
    fn copy_link(&self, from: &Place, to: &Place) -> Result<(), Trouble>;
    /// Gives what is at `from` the name `to`. [`Trouble::NotPossible`] where the service can only
    /// rename and replace.
    fn rename_new(&self, from: &Place, to: &Place) -> Result<(), Trouble>;
    /// Sets the mode, and the time of the last change. Only a file can take a time. Without one a new
    /// mode can change it.
    fn set(&self, at: &Place, mode: Option<u16>, mtime_ns: Option<u64>) -> Result<(), Trouble>;
    /// A new small file with these bytes. It has its name only when it is whole.
    fn write_new(&self, at: &Place, bytes: &[u8]) -> Result<(), Trouble>;
    /// What is in the small file `at`. If there are more than `most` bytes in it, the answer is
    /// [`Trouble::NotPossible`].
    fn read(&self, at: &Place, most: usize) -> Result<Vec<u8>, Trouble>;
    /// Comes back when this file, and all that was done before on its volume, would be there after
    /// a loss of power.
    fn sync(&self, at: &Place) -> Result<(), Trouble>;
    fn remove_file(&self, at: &Place) -> Result<(), Trouble>;
    /// [`Trouble::Exists`] if something is in it.
    fn remove_folder(&self, at: &Place) -> Result<(), Trouble>;
}

#[cfg(test)]
mod tests;
