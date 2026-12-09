//! Platform abstraction facilities

#![allow(unused)]

#[cfg(unix)]
pub(crate) mod unix;
#[cfg(unix)]
pub(crate) use unix as platform;

#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub(crate) use windows as platform;

#[cfg(target_family = "wasm")]
pub(crate) mod wasm;
#[cfg(target_family = "wasm")]
pub(crate) use wasm as platform;

#[cfg(target_os = "sumi")]
pub(crate) mod sumi;
#[cfg(target_os = "sumi")]
pub(crate) use sumi as platform;
// Sumi's `/boot/etc` parsers (Sumi patch 2) and signal names (Sumi patch 4) are plain
// text work: tested on the host too, as is its terminal echo (Sumi patch 11).
#[cfg(all(test, not(target_os = "sumi")))]
#[path = "sys/sumi/etc.rs"]
mod sumi_etc;
#[cfg(all(test, not(target_os = "sumi")))]
#[path = "sys/sumi/signal_names.rs"]
mod sumi_signal_names;
// Sumi's terminal echo through the job-control hook (Sumi patch 11): `std` and the hook only.
#[cfg(all(test, not(target_os = "sumi")))]
#[path = "sys/sumi/echo.rs"]
mod sumi_echo;

#[cfg(not(unix))]
pub(crate) mod stubs;

#[cfg(any(unix, windows))]
pub(crate) mod hostname;
#[cfg(any(unix, windows, target_os = "sumi"))]
pub(crate) mod os_pipes;
#[cfg(any(unix, windows))]
pub mod tokio_process;
#[cfg(any(unix, windows, target_os = "sumi"))]
pub(crate) mod tokio_tasks;

pub mod fs;

pub use platform::async_pipe;
#[cfg(any(unix, windows))]
pub(crate) use platform::commands;
pub(crate) use platform::env;
pub use platform::fd;
pub use platform::input;
pub(crate) use platform::network;
pub(crate) use platform::pipes;
pub use platform::poll;
pub use platform::process;
pub use platform::resource;
pub use platform::signal;
pub(crate) use platform::tasks;
pub use platform::terminal;
pub(crate) use platform::users;

pub use platform::PlatformError;
