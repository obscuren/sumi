#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
//! The desktop, for the programs that a Suzuri window's shell has connected to it. No other
//! program has a connection.
//!
//! `open` opens files in the desktop's apps, and starts apps. `appd` decides which app
//! a file gets. A caller hands over a file that it has already opened, with its
//! name, and never a path. So it can only pass on access that it has.
//!
//! `tell` lists the apps that run, and sends them requests. It never starts one.
//!
//! `security` lists what the installed apps may do, and takes rights back. It never grants one.
use std::{fmt, io};
pub use sumi_exchange::open::{Answer, App, Choice, Keep, Origin, Place};
pub use sumi_proto::app::{
    action::{Type, Value},
    control::ResultCode,
};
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

/// An app that runs. The number is its own for the whole session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    pub instance: u64,
    /// Where its bundle was when it started. The system's terminal is `Suzuri.app` in
    /// [`Origin::System`], although it is not in that folder.
    pub place: Place,
    /// It may go on without a window.
    pub background: bool,
    /// Not while it is still starting.
    pub ready: bool,
}
/// Which running app is meant. All that is given must fit, and only one app may.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    /// The name of its bundle, such as `Edit.app`.
    pub app: Option<String>,
    pub instance: Option<u64>,
}
impl Target {
    #[must_use]
    pub fn fits(&self, r: &Running) -> bool {
        self.instance.is_none_or(|n| n == r.instance)
            && self.app.as_ref().is_none_or(|a| *a == r.place.directory)
    }
}
/// An action that an app offers to the user's own programs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Method {
    pub name: String,
    pub arguments: Vec<Type>,
    pub result: Type,
    /// What it does, in the app's words.
    pub about: String,
}

/// The rights that an app can have beyond its own window, in the order of [`Rights`].
pub const RIGHTS: [&str; 3] = ["overlay", "geometry", "desktop"];
/// What an installed app may do. Each list has names of [`RIGHTS`]. The desktop remembers an
/// answer of the user until the app is replaced, updated or removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rights {
    pub place: Place,
    /// The user allowed these, and had that remembered.
    pub allowed: Vec<String>,
    /// The user denied these.
    pub denied: Vec<String>,
    /// The app runs and has these now, also if the user allowed them only once.
    pub live: Vec<String>,
}

/// The kind of the error if no clear answer came to a request that changes something.
/// It may or may not have been done, so do not send it again. The connection is over.
pub const UNCLEAR: io::ErrorKind = io::ErrorKind::ConnectionAborted;
/// In an [`io::Error`]: the desktop's answer to a request of `tell` or `security` that was not
/// done, or not surely. Any other error but [`UNCLEAR`] means that the desktop did not get the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused(pub ResultCode);
impl Refused {
    #[must_use]
    pub fn code(e: &io::Error) -> Option<ResultCode> {
        e.get_ref()?.downcast_ref().map(|Self(code)| *code)
    }
}
impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the desktop answered {:?}", self.0)
    }
}
impl std::error::Error for Refused {}
impl From<Refused> for io::Error {
    fn from(why: Refused) -> Self {
        Self::other(why)
    }
}
