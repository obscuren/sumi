//! Kernel objects, and the per-process handle tables that name them.

pub mod authority;
pub mod channel;
pub mod dma;
pub mod framebuffer;
pub mod futex;
pub mod handle;
#[cfg(target_arch = "x86_64")]
pub mod ioport;
#[cfg(target_arch = "aarch64")]
pub mod ioport {
    use super::job::Job;
    use alloc::sync::Arc;
    use sumi_abi::Error;
    /// No legacy I/O port space on virt. No such handle can be issued.
    #[derive(Debug)]
    pub enum IoPorts {}
    impl IoPorts {
        pub fn new(_: &Arc<Job>, _: u64, _: u64) -> Result<Arc<Self>, Error> {
            Err(Error::AccessDenied)
        }
        pub fn read(&self, _: u64, _: u64) -> Result<u32, Error> {
            match *self {}
        }
        pub fn write(&self, _: u64, _: u64, _: u64) -> Result<(), Error> {
            match *self {}
        }
    }
}
pub mod irq;
pub mod job;
pub mod log;
pub mod memory;
pub mod port;
pub mod quota;
pub mod stream;
pub mod timer;
pub mod wait;

use alloc::sync::Arc;

use sumi_abi::rights;

use crate::sched::Thread;
use crate::user::process::Process;

/// What a handle refers to.
#[derive(Clone, Debug)]
pub enum Object {
    /// The kernel's debug log; `WRITE` lets the holder log text tagged with its name.
    DebugLog,
    /// One end of a channel.
    Channel(Arc<channel::End>),
    /// A port: a queue of packets, posted by observations (`wait_async`) or queued by hand.
    Port(Arc<port::Port>),
    /// A timer; it asserts `SIG_SIGNALED` once its deadline has passed.
    Timer(Arc<timer::Timer>),
    /// An interrupt; it asserts `SIG_SIGNALED` from an interrupt's arrival to its
    /// acknowledgement.
    Irq(Arc<irq::Irq>),
    /// A range of I/O ports.
    IoPorts(Arc<ioport::IoPorts>),
    /// A PCI function's DMA object: memory objects pinned for its device.
    Dma(Arc<dma::Dma>),
    /// A memory object.
    Memory(Arc<memory::MemoryObject>),
    /// A quota: `WRITE` lets the holder create memory objects charged to the job that made it.
    Quota(Arc<quota::Quota>),
    /// A job; `SPAWN` lets the holder start processes in it.
    Job(job::LiveJob),
    /// A process; it asserts `SIG_EXITED` once it has ended.
    Process(Arc<Process>),
    /// A user thread; it asserts `SIG_EXITED` once it has ended and been reaped.
    Thread(Arc<Thread>),
    /// The identity authority; `SPAWN_AS` lets the holder spawn as any identity.
    IdentityAuthority(&'static authority::IdentityAuthority),
    /// The hardware authority; `HARDWARE` lets the holder create hardware objects.
    HardwareAuthority(&'static authority::HardwareAuthority),
    /// The code authority; `CODE` lets the holder freeze a memory object into code
    /// (`vmo_freeze`).
    CodeAuthority(&'static authority::CodeAuthority),
    /// The power authority; `POWER` lets the holder power the machine off or restart it
    /// (`system_power`).
    PowerAuthority(&'static authority::PowerAuthority),
    /// The debug authority (only with SIP off); `INSPECT` lets the holder open any process
    /// with `INSPECT`.
    DebugAuthority(&'static authority::DebugAuthority),
    /// The log source; `READ` lets the holder make log readers of the system log.
    LogSource(&'static log::LogSource),
    /// A log reader: a cursor into the system log; it asserts `SIG_READABLE` while the log
    /// holds a record it has not read.
    LogReader(Arc<log::LogReader>),
    /// The framebuffer; `WRITE` lets the holder claim the screen (`framebuffer_claim`).
    Framebuffer(&'static framebuffer::Framebuffer),
    /// One end of a stream (a pipe's kernel object): `WRITE` lets the holder write bytes to
    /// the other end, `READ` read what the other end wrote. It asserts `SIG_READABLE`,
    /// `SIG_WRITABLE` and `SIG_PEER_CLOSED` as a channel end does.
    Stream(Arc<stream::End>),
    /// A suspend token (`job_suspend`): while it lives, its job's subtree runs no user code.
    /// It has no signals and no rights of its own to use; closing its last handle resumes the
    /// job.
    SuspendToken(
        // Never read: the handle only holds it, and dropping it resumes the job.
        #[expect(dead_code, reason = "held only: its drop resumes the job")] Arc<job::SuspendToken>,
    ),
}

/// The rights of the debug-log handle the kernel gives the programs it starts.
pub const DEBUG_LOG_RIGHTS: u32 = rights::WRITE | rights::DUPLICATE | rights::TRANSFER;

/// The rights of a job handle `job_create` hands out through a parent handle without `APP`:
/// never `INSPECT`.
pub const JOB_RIGHTS: u32 = sumi_abi::JOB_RIGHTS;
/// The rights of init's `root_job`, and of a job handle `job_create` hands out through a parent
/// handle with `APP`: [`JOB_RIGHTS`] and `APP` (hardening spec §4.6).
pub const APP_JOB_RIGHTS: u32 = sumi_abi::APP_JOB_RIGHTS;

/// The handles of the programs the kernel tests start directly, without a bootstrap channel
/// (`HandleTable::with_initial`): a debug-log handle as `Handle(1)`.
#[cfg(feature = "ktest")]
pub fn debug_log_initial() -> [(Object, u32); 1] {
    [(Object::DebugLog, DEBUG_LOG_RIGHTS)]
}
