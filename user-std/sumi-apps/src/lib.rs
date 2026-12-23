#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
//! Opens files in the desktop's apps, and starts apps. `appd` decides which app
//! a file gets. A caller hands over a file that it has already opened, with its
//! name, and never a path. So it can only pass on access that it has.
//!
//! Only a program that a Suzuri window's shell has connected can do this.
pub use sumi_exchange::open::{Answer, App, Choice, Keep, Origin, Place};
#[cfg(target_os = "sumi")]
mod client;
#[cfg(target_os = "sumi")]
pub use client::Client;
#[cfg(any(test, target_os = "sumi"))]
mod talk;

/// What to open, beside the opened file itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct File<'a> {
    /// Without its folder.
    pub name: &'a str,
    /// The app to open it in. Without one, `appd` finds it by the file's type.
    pub app: Option<App<'a>>,
    /// The type of the [`Choice`] that the user took.
    pub mime: Option<&'a str>,
    pub keep: Keep,
}
