//! Kernel objects, and the per-process handle tables that name them.

pub mod channel;
pub mod handle;
pub mod job;
pub mod memory;
pub mod wait;

use alloc::sync::Arc;

use sumi_abi::rights;

use crate::user::process::Process;

/// What a handle refers to.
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
    /// A job; `SPAWN` lets the holder start processes in it.
    Job(Arc<job::Job>),
    /// A process; it asserts `SIG_EXITED` once it has ended.
    Process(Arc<Process>),
}

/// The rights of the debug-log handle the kernel gives the programs it starts.
pub const DEBUG_LOG_RIGHTS: u32 = rights::WRITE | rights::DUPLICATE | rights::TRANSFER;

/// The rights of a job handle the kernel hands out (init's `root_job`): never `INSPECT`.
pub const JOB_RIGHTS: u32 =
    rights::SPAWN | rights::MANAGE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;

/// The handles of the programs the kernel tests start directly, without a bootstrap channel
/// (`HandleTable::with_initial`): a debug-log handle as `Handle(1)`.
#[cfg(feature = "ktest")]
pub fn debug_log_initial() -> [(Object, u32); 1] {
    [(Object::DebugLog, DEBUG_LOG_RIGHTS)]
}
