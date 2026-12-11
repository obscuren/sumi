//! Sumi (Sumi patch 2): a platform with `std` (files through its file servers, threads,
//! pipes over kernel streams) but no signals, process groups or terminal attributes of the
//! Unix kind. Processes start only through the embedder's
//! [`ProcessLauncher`](crate::extensions::ProcessLauncher) (Fude's spawns each pipeline into a
//! job of its own), and job control goes through its [`JobControl`](crate::jobcontrol) hook.
//! Modelled on the `wasm` branch; like it, `not(unix)`, so the stubs fill what Sumi lacks.
//! It uses `std` only, never Sumi's own crates: what needs Sumi's protocols is the embedder's.

pub use crate::sys::stubs::async_pipe;
pub mod accounts;
mod echo;
pub(crate) mod env;
pub(crate) mod etc;
pub mod fd;
pub(crate) mod fs;
pub use crate::sys::stubs::input;
pub(crate) mod network;
pub(crate) use crate::sys::os_pipes as pipes;
pub use crate::sys::stubs::poll;
pub mod process;
pub use crate::sys::stubs::resource;
pub mod signal;
mod signal_names;
pub(crate) use crate::sys::tokio_tasks as tasks;
pub mod terminal;
/// Public for its embedder seam, `set_own_ids` (Sumi patch 18); the rest is the crate's.
pub mod users;

/// Platform-specific errors.
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {}
