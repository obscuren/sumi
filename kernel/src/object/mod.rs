//! Kernel objects, and the per-process handle tables that name them.

pub mod channel;
pub mod handle;
pub mod job;
pub mod memory;
pub mod wait;

use alloc::sync::Arc;

use sumi_abi::rights;

/// What a handle refers to. Later tasks add the other kinds (jobs, processes...).
#[derive(Clone, Debug)]
pub enum Object {
    /// The kernel's debug log; `WRITE` lets the holder log text tagged with its name.
    DebugLog,
    /// One end of a channel.
    Channel(Arc<channel::End>),
    /// A set of objects to wait on at once.
    WaitSet(Arc<wait::WaitSet>),
    /// A memory object.
    Memory(Arc<memory::MemoryObject>),
}

/// The handles every program started by the kernel (init, the test programs) gets: a debug-log
/// handle as `Handle(1)`.
pub fn debug_log_initial() -> [(Object, u32); 1] {
    [(
        Object::DebugLog,
        rights::WRITE | rights::DUPLICATE | rights::TRANSFER,
    )]
}
