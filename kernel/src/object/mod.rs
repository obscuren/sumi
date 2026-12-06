//! Kernel objects, and the per-process handle tables that name them.

pub mod handle;
pub mod job;

use sumi_abi::rights;

/// What a handle refers to. Later phases add the other kinds (channels, memory, jobs...).
#[derive(Clone, Debug)]
pub enum Object {
    /// The kernel's debug log; `WRITE` lets the holder log text tagged with its name.
    DebugLog,
}

/// The handles every program started by the kernel (init, the test programs) gets: a debug-log
/// handle as `Handle(1)`.
pub fn debug_log_initial() -> [(Object, u32); 1] {
    [(
        Object::DebugLog,
        rights::WRITE | rights::DUPLICATE | rights::TRANSFER,
    )]
}
