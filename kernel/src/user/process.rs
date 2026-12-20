//! Processes: what a running program holds, how it is started ([`spawn`]), how it ends, and
//! how others see it end.
//!
//! # Threads
//!
//! A process starts with one thread and makes more with `thread_create`; they run on
//! whichever cores the scheduler gives them, and other processes' threads act on the process
//! from other cores at the same time (kill it, wait for it, read its memory, close the
//! handles they hold to it). Its list of threads ([`ProcessThreads`], under its own lock)
//! holds the threads that are *live* (started and not yet ending), how many are not reaped
//! yet, and, once the process is *ending*, how it ends.
//!
//! # Life and death
//!
//! A process begins to end, once, for the first of these (spec §8.2), which also decides how
//! it ends:
//! - a thread calls `exit(code)`: `Exited(code)`;
//! - a thread faults in user mode: `Killed { vector }`;
//! - someone kills it ([`Process::kill`], `process_kill`, `job_kill`):
//!   `Killed { vector: KILL_BY_MANAGE }`;
//! - its last live thread calls `thread_exit(code)`: `Exited(code)`.
//!
//! Then every other live thread is killed (`sched::kill`: it ends at its next kernel entry or exit,
//! as `Killed { vector: KILL_BY_MANAGE }`), [`KILL_BATCH`] per hold of the list's lock with
//! interrupts on between holds (invariant L7; a thread that exits or faults kills its siblings
//! before it turns interrupts off to end), and no new thread starts (`thread_create` gives
//! `Invalid`). The thread that caused it ends with its own status. Once the last thread is reaped
//! (`sched`), [`Process::thread_reaped`] releases everything the process held — its handles (and
//! with them its channels, queued messages, ports, the observations made through its handles, and
//! memory objects), its address space with its mappings, its place in its job — and only then
//! records how it ended and raises `SIG_EXITED`. So the address space outlives every thread that
//! could run on it, and whoever sees `SIG_EXITED` sees the job's usage back where it was, but for
//! the process object itself: its `Arc` (with its name and its exit signal), which lives on while
//! someone holds a handle to it (or to one of its threads), to read its status, and goes with the
//! last of those: a close that races the reaper's raise waits for it in the process's `Drop`, so
//! the reaper never holds the last reference (see `ExitSignal`'s "The raiser's reference").
//!
//! The list's lock comes before the registry, every thread's own lock and every run queue, and it
//! nests the process's handle-table lock ([`Process::start_created`] puts a new thread's handle in
//! under it); waiter lists, futex buckets and timer queues never nest with it, in either direction.
//! The full order is `sched`'s "Locks": waiter lists (futex buckets among them), then a core's
//! timer queue, then a thread's own lock, then a core's run queue; and a process's list of threads,
//! then the registry, a thread's own lock and a core's run queue. A thread starts, and siblings are
//! killed (a batch per hold), under the list's lock. No last reference to a thread is dropped under
//! it: a thread in `live` keeps itself alive until it is reaped, which comes only after it has left
//! `live`.
//!
//! # Starting
//!
//! [`spawn`] loads an ELF image into a new process of a job. Everything is charged and made
//! first ([`prepare`]), the process slot (`Processes`) before anything else; the handles the
//! child is given go in only when nothing can fail any more ([`Prepared::start`]). The child's
//! only handle is `Handle(1)`, the reading end of its bootstrap channel, whose one message
//! holds the handles it was given and their names.

use crate::arch::interrupts;
use alloc::collections::LinkedList;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use core::fmt;
use core::ops::{Deref, DerefMut};
#[cfg(feature = "ktest")]
use core::sync::atomic::AtomicU32;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::{
    Error, Handle, KILL_BY_MANAGE, MSG_MAX_BYTES, SIG_EXITED, SPAWN_CMDLINE_MAX, SPAWN_MAX_HANDLES,
    SPAWN_NAME_MAX, Stamp, THREAD_RIGHTS, rights,
};
use sumi_elf::ElfError;

use super::identity::Identity;
use super::loader::{self, ElfSource, LoadError, Loaded};
use super::next_pid;
use crate::klog::kwarn;
use crate::mm::heap;
use crate::mm::vmm::{AddressSpace, Resident, Root};
use crate::object::Object;
use crate::object::channel::Bootstrap;
use crate::object::handle::HandleTable;
use crate::object::job::{
    Charge, ChargeKind, Job, PID_ENTRY_HEADROOM, entry_headroom, remove_first,
};
use crate::object::timer::{TIMER_COUNT_HEADROOM, TimerCount};
use crate::object::wait::{self, ExitSignal, ObserverList, Waitable, WaiterList};
use crate::sched::{self, ExitStatus, Thread, ThreadId, UserThread};
use crate::sync::{IrqSpinLock, Mutex, MutexGuard};

/// The headroom of a process (`mm::heap::charging`) besides its name, its handle table and
/// its threads (each allocated on its own): the `Process` in its `Arc` (what a `Weak<Process>`
/// keeps allocated once the process is gone), its exit signal, its timer count, and its entry
/// in its job's list of processes (freed when it ends).
pub const PROCESS_HEADROOM: u64 = heap::arc_headroom::<Process>()
    + wait::EXIT_SIGNAL_HEADROOM
    + TIMER_COUNT_HEADROOM
    + PID_ENTRY_HEADROOM;

/// The headroom of a thread's entry in its process's list of live threads (allocated with
/// the thread).
pub const LIVE_ENTRY_HEADROOM: u64 = entry_headroom::<Weak<Thread>>();

/// The rights of a new process's bootstrap end (`Handle(1)`): it can only be read.
const BOOTSTRAP_RIGHTS: u32 = rights::READ | rights::WAIT;

/// A user process: an address space, a handle table and a name, in a job.
pub struct Process {
    /// Immutable main executable provenance, independent of the starter.
    pub image_tag: u64,
    /// Unique for the whole boot.
    pub pid: u64,
    /// Everything the process uses is charged to this job (and its ancestors).
    pub job: Arc<Job>,
    /// Tags the process's `debug_write` output; at most `SPAWN_NAME_MAX` bytes.
    pub name: String,
    /// The command line its starter declared (`SpawnArgs::cmdline`, phase 7.6): at most
    /// `SPAWN_CMDLINE_MAX` bytes, as `process_name_ok` allows; empty if it declared none.
    /// The starter's word, shown by `process_info` and never checked against anything.
    /// Charged to the job with the process.
    pub cmdline: String,
    /// Who the process acts as; the kernel stamps it on every message the process sends.
    pub identity: Identity,
    /// The address space; `None` once the process has ended (see [`Process::space`]).
    ///
    /// Changed only by the process's own threads, in `vmo_map` and `vmo_unmap`. A system call
    /// that copies to or from user memory does not hold it: the copy is fault-tolerant, so an
    /// unmap by another thread of the process at the same time makes it return `Fault`, never
    /// crash (see `uaccess` and the commit-point rule in `usercopy`).
    ///
    /// Other processes take it too, on any core, to read this one's memory
    /// ([`Process::with_space`], for `process_read_memory`): one page at a time into a kernel
    /// buffer, holding no other lock, and never their own address space's (ruling R21). No
    /// thread ever holds two address-space locks: two processes reading each other while each
    /// held its own would wait for each other forever. Such a reader runs at the kernel's level
    /// from before it asks for the lock until after it lets go (see [`Process::with_space`] and
    /// `sched`'s "Priorities"), so the reaper, which takes the lock to release an ended process,
    /// never waits on a holder that user priorities keep off every core.
    ///
    /// A sleeping lock ([`Mutex`]): a thread that finds it held blocks until it is its turn
    /// (first come, first served) instead of spinning. Its holder runs with interrupts on and
    /// may be preempted, or block, while it holds it: mapping, unmapping and checking a range
    /// take time linear in a size the user chose, and `vmo_unmap` waits under it for the
    /// unmap's TLB shootdown (the address space must not change between the unmap and its
    /// shootdown; see `tlb`). A waiter that spun would hold its core meanwhile, and under
    /// strict priorities a waiter of higher priority on the holder's core would never let the
    /// holder run again. No interrupt path takes it: the scheduler switches by `root`, and a
    /// user fault kills the thread without touching the address space (it is freed when the
    /// thread is reaped).
    ///
    /// **An address-space lock is never taken with interrupts off.** A waiter blocks, and a
    /// holder may block, neither of which is allowed with interrupts off. Interrupts are off
    /// under every [`IrqSpinLock`] (the handle table, a channel's lock, the channel owner
    /// lock, a job's), so it is never taken under one: system calls check user ranges early,
    /// before they take the handle table, and the copies themselves (`usercopy`) take no lock
    /// at all, so they may run under one. [`Process::space`] and [`Process::with_space`]
    /// assert it. The reverse is fine: an [`IrqSpinLock`] may be
    /// taken while this lock is held (a mapping charges the job, for one). This is the one
    /// statement of the rule; the other places that rely on it point here.
    space: Mutex<Option<AddressSpace>>,
    /// The PML4 of `space`, which never changes: the scheduler switches to it without the lock.
    root: Root,
    /// The resident pages of `space`, read without the lock (`process_info`); 0 once the
    /// space is gone.
    resident: Resident,
    /// The CPU time its threads have run, ended ones included, in nanoseconds: each stretch
    /// is added to it as it is added to the thread's own count (`sched::account`, at each
    /// switch and tick), so it never goes down and nothing walks the threads to sum it
    /// (invariant L7).
    cpu_ns: AtomicU64,
    /// What the process can refer to; every system call that acts on an object names it here.
    /// Emptied when the process ends.
    pub handles: IrqSpinLock<HandleTable>,
    /// Its threads, and how it ends (see "Threads" and "Life and death").
    threads: IrqSpinLock<ProcessThreads>,
    /// How many timers it made are alive, at most `TIMERS_PER_PROCESS`: each holds one until
    /// it dies, wherever its handles went (`timer`'s "How many").
    pub timers: Arc<TimerCount>,
    /// How it ended, raised once it has (`SIG_EXITED`), and the threads waiting for that.
    end: Arc<ExitSignal>,
    /// While it runs: the process slot (`Processes`).
    live: IrqSpinLock<Option<Charge>>,
    /// Its first thread, once started (ktest builds; 0 before).
    #[cfg(feature = "ktest")]
    first_thread: AtomicU64,
    /// The core its last thread last ran on, recorded when it ended (ktest builds; `u32::MAX`
    /// before).
    #[cfg(feature = "ktest")]
    ended_on: AtomicU32,
    /// Its threads reaped so far, and how many had been when it ended (ktest builds).
    #[cfg(feature = "ktest")]
    reaps: AtomicU32,
    #[cfg(feature = "ktest")]
    reaps_at_end: AtomicU32,
}

/// Threads `thread_create` made but did not start because their process was ending (ktest
/// builds).
#[cfg(feature = "ktest")]
pub static REFUSED_ENDING: AtomicU64 = AtomicU64::new(0);

/// A process's threads (see "Threads" in the module docs).
struct ProcessThreads {
    /// Its live threads: started, and not yet ending (a thread leaves as it begins to end, in
    /// `sched::end`). Each is in the scheduler's registry and holds its own reference.
    live: LinkedList<Weak<Thread>>,
    /// Its threads started and not reaped yet. The process ends when this drops to 0.
    unreaped: usize,
    /// How it ends, once it is ending: set once, by the first cause.
    ending: Option<ExitStatus>,
}

/// How many live threads a process's kill of its threads takes per hold of its list's lock
/// ([`Process::begin_ending`]).
pub(crate) const KILL_BATCH: usize = 16;

/// How long a kill sleeps right after its first hold of the list's lock, which began the
/// ending, before it marks any thread (ktest builds; 0: not at all): to hold that gap open
/// for `kill_outruns_higher_levels`.
#[cfg(feature = "ktest")]
pub static KILL_PAUSE_NS: AtomicU64 = AtomicU64::new(0);

/// Sleeps for [`KILL_PAUSE_NS`], once, if it is set (ktest builds).
#[cfg(feature = "ktest")]
fn pause_after_first_hold() {
    let pause = KILL_PAUSE_NS.swap(0, Ordering::SeqCst);
    if pause > 0 {
        sched::sleep(pause);
    }
}

impl ProcessThreads {
    /// Begins to end with `status`, unless it is ending already: then how many threads are
    /// live, all of which the caller kills ([`Process::begin_ending`]).
    fn begin_ending(&mut self, status: ExitStatus) -> Option<usize> {
        if self.ending.is_some() {
            return None;
        }
        self.ending = Some(status);
        Some(self.live.len())
    }

    /// Kills the first `n` live threads, all but `spare` (if it is one of them), and moves
    /// them to the back of the list. Allocates and frees nothing; `n` steps.
    fn kill_front(&mut self, n: usize, spare: *const Thread) {
        for t in self.live.iter().take(n) {
            #[cfg(feature = "ktest")]
            sched::budget::step();
            // Not the last reference: a live thread holds its own until it is reaped, which
            // happens only after it has left `live`, under this lock.
            if let Some(t) = t.upgrade()
                && !core::ptr::eq(&*t, spare)
            {
                sched::kill(&t);
            }
        }
        let mut rest = self.live.split_off(n);
        rest.append(&mut self.live);
        self.live = rest;
    }

    /// Starts `thread`, which becomes live. In a process that is ending only a thread killed
    /// before it starts may start (asserted: it never reaches user mode).
    fn start(&mut self, mut thread: UserThread, detached: bool) -> ThreadId {
        assert!(
            self.ending.is_none() || thread.killed(),
            "process: a thread started in an ending process"
        );
        // Allocated with the thread: linking it allocates nothing under this lock.
        self.live.append(&mut thread.take_live_entry());
        self.unreaped += 1;
        sched::start(thread, detached)
    }
}

impl fmt::Debug for Process {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Process")
            .field("pid", &self.pid)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The address space of a running process, locked (see [`Process::space`]).
pub struct Space<'a>(MutexGuard<'a, Option<AddressSpace>>);

impl Deref for Space<'_> {
    type Target = AddressSpace;

    fn deref(&self) -> &AddressSpace {
        self.0.as_ref().expect("process: its address space is gone")
    }
}

impl DerefMut for Space<'_> {
    fn deref_mut(&mut self) -> &mut AddressSpace {
        self.0.as_mut().expect("process: its address space is gone")
    }
}

impl Process {
    /// Charges a process slot (`Processes`) to `job`: the first step of making a process, so
    /// a job with no room for one more fails before anything is loaded. `NoMemory` if it has
    /// none.
    pub fn reserve(job: &Arc<Job>) -> Result<Charge, Error> {
        Job::charge(job, ChargeKind::Processes, 1)
    }

    /// A process in the job of `slot` (from [`Process::reserve`]) called `name`, acting as
    /// `identity`, with a new pid, from an address space and a handle table charged to that
    /// job. Allocated for that job in a charging scope taken before anything is allocated
    /// ([`PROCESS_HEADROOM`] and its name): `NoMemory` if the job has no room. With no command
    /// line (ktest builds: `prepare_linked` gives one, [`Process::new_with_cmdline`]).
    #[cfg(feature = "ktest")]
    pub fn new(
        slot: Charge,
        name: &str,
        identity: Identity,
        space: AddressSpace,
        handles: HandleTable,
    ) -> Result<Arc<Process>, Error> {
        Process::new_with_cmdline(slot, name, "", 0, identity, space, handles)
    }

    /// [`Process::new`], with the command line `cmdline` (at most `SPAWN_CMDLINE_MAX` bytes,
    /// checked by the caller), charged with the rest.
    pub fn new_with_cmdline(
        slot: Charge,
        name: &str,
        cmdline: &str,
        image_tag: u64,
        identity: Identity,
        space: AddressSpace,
        handles: HandleTable,
    ) -> Result<Arc<Process>, Error> {
        let job = slot.job().clone();
        let headroom = PROCESS_HEADROOM
            + heap::array_headroom::<u8>(name.len())
            + heap::array_headroom::<u8>(cmdline.len());
        heap::charging(&job.clone(), headroom, move || {
            Process::make(
                job, slot, name, cmdline, image_tag, identity, space, handles,
            )
        })?
    }

    /// [`Process::new`]'s process, in its job's charging scope.
    fn make(
        job: Arc<Job>,
        slot: Charge,
        name: &str,
        cmdline: &str,
        image_tag: u64,
        identity: Identity,
        space: AddressSpace,
        handles: HandleTable,
    ) -> Result<Arc<Process>, Error> {
        let copy = |text: &str| {
            let mut owned = String::new();
            owned
                .try_reserve_exact(text.len())
                .map_err(|_| Error::NoMemory)?;
            owned.push_str(text);
            Ok::<String, Error>(owned)
        };
        let owned = copy(name)?;
        let cmdline = copy(cmdline)?;
        let end = ExitSignal::new();
        let timers = TimerCount::new();
        let pid = next_pid();
        Ok(Arc::new_cyclic(|me| {
            // Found through its job from now on (its entry cannot be upgraded until this
            // returns).
            job.add_process(pid, me.clone());
            Process {
                pid,
                job,
                name: owned,
                image_tag,
                cmdline,
                identity,
                root: space.root(),
                resident: space.resident(),
                cpu_ns: AtomicU64::new(0),
                space: Mutex::new(Some(space)),
                handles: IrqSpinLock::new(handles),
                threads: IrqSpinLock::new(ProcessThreads {
                    live: LinkedList::new(),
                    unreaped: 0,
                    ending: None,
                }),
                end,
                timers,
                live: IrqSpinLock::new(Some(slot)),
                #[cfg(feature = "ktest")]
                first_thread: AtomicU64::new(0),
                #[cfg(feature = "ktest")]
                ended_on: AtomicU32::new(u32::MAX),
                #[cfg(feature = "ktest")]
                reaps: AtomicU32::new(0),
                #[cfg(feature = "ktest")]
                reaps_at_end: AtomicU32::new(0),
            }
        }))
    }

    /// The PML4 of the process's address space, to switch to it.
    pub fn root(&self) -> Root {
        self.root
    }

    /// Adds `ns` to its CPU time (`sched::account`, interrupts off, for a thread of it that
    /// ran that long).
    pub fn add_cpu_ns(&self, ns: u64) {
        // Relaxed: a count that only grows, read as it is.
        self.cpu_ns.fetch_add(ns, Ordering::Relaxed);
    }

    /// The CPU time its threads have run, ended ones included, in nanoseconds; it never goes
    /// down. A thread's running stretch counts at the next tick or switch on its core.
    pub fn cpu_ns(&self) -> u64 {
        self.cpu_ns.load(Ordering::Relaxed)
    }

    /// The user pages mapped present in its address space, device memory not counted; 0 once
    /// the address space is gone. Takes no lock.
    pub fn resident_pages(&self) -> u64 {
        self.resident.pages()
    }

    /// How many of its threads are live (started and not ending), and whether it is ending:
    /// one hold of its list's lock, constant work (the list keeps its length).
    pub fn thread_state(&self) -> (usize, bool) {
        let threads = self.threads.lock();
        (threads.live.len(), threads.ending.is_some())
    }

    /// The address space, locked. Only for the process's own running threads (in their system
    /// calls), whose process has not ended: the space goes only once its last thread is
    /// reaped. Asserted: a user thread of another process uses [`Process::with_space`], which
    /// raises it to the kernel's level while it holds the lock (kernel threads, at that level
    /// already, may use either).
    /// Never with interrupts off (see the `space` field): asserted.
    pub fn space(&self) -> Space<'_> {
        assert_interrupts_on();
        assert!(
            sched::current_process_is_none_or(self),
            "process: another process's address space taken without its ceiling"
        );
        Space(self.space.lock())
    }

    /// Runs `f` on the address space, holding its lock only meanwhile; `None` if the process
    /// has ended and its address space is gone. For another process reading this one's memory
    /// (see the `space` field); the process's own system calls use [`Process::space`]. Never
    /// with interrupts off (see the `space` field): asserted.
    ///
    /// The calling thread runs at the kernel's level from before it takes the lock until after
    /// it lets go (`sched::raise_ceiling`, ruling S21): the reaper takes this lock to release
    /// the process once it has ended, and a holder at a user level could be kept off every core
    /// by threads of higher user levels, and the reaper with it, for good. Raising here rather
    /// than at the call sites covers every user of another process's address space, since
    /// [`Process::space`] serves only the process's own threads (and kernel threads), which
    /// never hold it when the reaper needs it: it releases a process only once all its threads
    /// are reaped. `f` should be short (one page, for `process_read_memory`): it runs at the
    /// kernel's level.
    pub fn with_space<R>(&self, f: impl FnOnce(&AddressSpace) -> R) -> Option<R> {
        assert_interrupts_on();
        let ceiling = sched::raise_ceiling();
        let result = self.space.lock().as_ref().map(f);
        // After the lock is released (with the statement above): going back to its level
        // takes this thread's own lock and a run queue's.
        drop(ceiling);
        result
    }

    /// Closes `h` in the process's table (`handle_close`); `BadHandle` if it names nothing.
    /// Cancels the observations made through `h`, under the table's lock (see
    /// `wait::cancel_observers`), and wakes the threads waiting on its object: a wait through
    /// `h` ends with `BadHandle` (see `wait::wait_handle`). What the cancel freed and the
    /// object are dropped last, with no lock held: either may hold a last reference.
    pub fn close_handle(&self, h: Handle) -> Result<(), Error> {
        let (object, freed) = {
            let mut table = self.handles.lock();
            let (object, _) = table.remove(h)?;
            let freed = wait::cancel_observers(&object, self.pid, h);
            (object, freed)
        };
        drop(freed);
        wait::wake_waiters_of(&object);
        drop(object);
        Ok(())
    }

    /// The observations of the process (`wait_async` for `SIG_EXITED`).
    pub fn observers(&self) -> &Arc<ObserverList> {
        self.end.observers()
    }

    /// Its first thread (ktest builds; 0 before it has started).
    #[cfg(feature = "ktest")]
    pub fn thread_id(&self) -> ThreadId {
        self.first_thread.load(Ordering::Acquire)
    }

    /// The core its last thread last ran on, once it has ended (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn ended_on(&self) -> Option<u32> {
        let cpu = self.ended_on.load(Ordering::SeqCst);
        (cpu != u32::MAX).then_some(cpu)
    }

    /// Its threads reaped so far, and how many had been when it ended (0 before; ktest
    /// builds).
    #[cfg(feature = "ktest")]
    pub fn reaps(&self) -> (u32, u32) {
        (
            self.reaps.load(Ordering::SeqCst),
            self.reaps_at_end.load(Ordering::SeqCst),
        )
    }

    /// How it ended; `None` while it runs.
    pub fn status(&self) -> Option<ExitStatus> {
        self.end.status()
    }

    /// The signals it asserts: `SIG_EXITED` once it has ended.
    pub fn signals(&self) -> u32 {
        self.end.signals()
    }

    /// The threads waiting for it to end.
    pub fn waiters(&self) -> &WaiterList {
        self.end.waiters()
    }

    /// Kills it: it begins to end as `Killed { vector: KILL_BY_MANAGE }` (see "Life and death"),
    /// unless it is ending already, and every live thread is killed, by this caller or, if the
    /// process was ending already, by the caller that began it, which may still be at it when this
    /// one returns ([`Process::begin_ending`]: it finishes at the kernel level). A first thread
    /// that has not started yet starts killed ([`Process::start_first`]): it ends without ever
    /// entering user mode. The list's lock makes the two exclusive, so no kill is lost between
    /// them.
    pub fn kill(&self) {
        self.begin_ending(
            ExitStatus::Killed {
                vector: KILL_BY_MANAGE,
            },
            core::ptr::null(),
        );
    }

    /// Begins to end with `status`, unless it is ending already (see "Life and death"); if it
    /// begins now, kills every live thread but `spare` (the caller, ending itself; or null),
    /// [`KILL_BATCH`] per hold of the list's lock, letting go of it, with interrupts on,
    /// between batches (invariant L7). Each batch moves to the back of the list, so the
    /// threads still to kill stay in front: threads that leave meanwhile only make later
    /// batches kill some twice (which does nothing), and every thread started after the
    /// ending began was killed before it started. The caller is raised to
    /// [`sched::KERNEL_PRIORITY`] (`sched::raise_ceiling`) before the hold that begins the
    /// ending, and stays raised until its last batch, as each thread it marks is: from the
    /// moment the process is ending, no user thread, not even an unmarked victim, keeps it
    /// from its last batch. A second caller finds the process ending and returns at once,
    /// maybe before the first caller's batches are done; those run to their end at the kernel
    /// level. Thread context, holding no spinning lock (asserted).
    pub fn begin_ending(&self, status: ExitStatus, spare: *const Thread) {
        assert!(
            interrupts::are_enabled(),
            "process: its threads killed with interrupts off"
        );
        // Raised before the first hold, which may begin the ending: once it has, the caller
        // must not run at its own level, with no thread marked yet. Put back as this returns,
        // with no lock held (see `sched::raise_ceiling`), whichever way it returns.
        let _ceiling = sched::raise_ceiling();
        let Some(mut left) = self.threads.lock().begin_ending(status) else {
            return;
        };
        #[cfg(feature = "ktest")]
        pause_after_first_hold();
        while left > 0 {
            let mut threads = self.threads.lock();
            let n = left.min(KILL_BATCH).min(threads.live.len());
            if n == 0 {
                return;
            }
            threads.kill_front(n, spare);
            left -= n;
        }
    }

    /// Blocks the calling kernel thread until the process has ended; returns how.
    pub fn wait_exit(self: &Arc<Self>) -> ExitStatus {
        let me = Waitable::Process(self.clone());
        wait::wait_one(&me, SIG_EXITED, None).expect("process: a kernel wait cannot fail");
        self.status().expect("process: SIG_EXITED without a status")
    }

    /// Starts the process's first `thread`, `detached` (reaped by the reaper) or not (joined by
    /// a kernel test). If the process was killed before (it is ending), the thread starts
    /// killed: it ends without entering user mode, and the process with it.
    fn start_first(&self, mut thread: UserThread, detached: bool) -> ThreadId {
        let mut threads = self.threads.lock();
        if threads.ending.is_some() {
            thread.kill_before_start();
        }
        #[cfg(feature = "ktest")]
        self.first_thread.store(thread.id(), Ordering::Release);
        threads.start(thread, detached)
    }

    /// Starts `thread`, made by `thread_create` in this process, and gives it a handle in the
    /// process's table with `THREAD_RIGHTS`, both under the list's lock, so no one sees the
    /// handle before the thread has started. `Invalid` if the process is ending, `NoMemory`
    /// if the table is full: then the thread never starts, and is dropped (with everything it
    /// was charged) after the locks are released.
    pub fn start_created(&self, thread: UserThread) -> Result<Handle, Error> {
        let mut thread = Some(thread);
        let result = {
            let mut threads = self.threads.lock();
            if threads.ending.is_some() {
                #[cfg(feature = "ktest")]
                REFUSED_ENDING.fetch_add(1, Ordering::Relaxed);
                Err(Error::Invalid)
            } else {
                let t = thread.as_ref().expect("not started yet").thread().clone();
                // A failed insert drops the clone under the lock: not the last reference
                // (`thread` holds one).
                let h = self.handles.lock().insert(Object::Thread(t), THREAD_RIGHTS);
                if h.is_ok() {
                    threads.start(thread.take().expect("not started yet"), true);
                }
                h
            }
        };
        drop(thread);
        result
    }

    /// Called by `sched::end` as thread `me` of this process begins to end with `status`
    /// (interrupts disabled): it leaves the live threads; if it was the last live thread, the
    /// process begins to end with `status`, unless it was ending already (see "Life and
    /// death"), with no thread left to kill. If `whole` (it called `exit`, or faulted), the
    /// process is ending already: `sched::end` began it, and killed the other threads, with
    /// interrupts on ([`Process::begin_ending`]).
    pub fn thread_ending(&self, me: &Thread, status: ExitStatus, whole: bool) {
        let mut threads = self.threads.lock();
        remove_first(&mut threads.live, |t| core::ptr::eq(t.as_ptr(), me));
        if threads.live.is_empty() {
            threads.begin_ending(status);
        }
        assert!(
            !whole || threads.ending.is_some(),
            "process: a thread ended it without killing the rest"
        );
    }

    /// Called by `sched` once a thread of `process`, which last ran on core `last_cpu`, has
    /// been reaped. When it was the last one, the process ends: it releases everything it
    /// holds, lets go of `process`, and then records how it ended and wakes the threads
    /// waiting for that (`SIG_EXITED`). Runs in a kernel thread with interrupts enabled.
    pub fn thread_reaped(process: Arc<Process>, last_cpu: u32) {
        let ended = {
            let mut threads = process.threads.lock();
            assert!(threads.unreaped > 0, "process: a thread reaped twice");
            threads.unreaped -= 1;
            if threads.unreaped > 0 {
                None
            } else {
                assert!(threads.live.is_empty(), "process: a live thread was reaped");
                Some(
                    threads
                        .ending
                        .expect("process: its last thread ended, it did not"),
                )
            }
        };
        #[cfg(feature = "ktest")]
        let reaps = process.reaps.fetch_add(1, Ordering::SeqCst) + 1;
        let Some(status) = ended else {
            return;
        };
        #[cfg(feature = "ktest")]
        {
            process.reaps_at_end.store(reaps, Ordering::SeqCst);
            process.ended_on.store(last_cpu, Ordering::SeqCst);
        }
        #[cfg(not(feature = "ktest"))]
        let _ = last_cpu;
        process.release();
        // Whoever sees `SIG_EXITED` finds this reference to the process gone (unless a thread
        // object, kept by a handle, still holds the process: then only its object stays
        // charged), and the one to its signal is gone before they can close the process (see
        // `ExitSignal`'s "The raiser's reference"). If this was the last reference, nobody can
        // see the signal: it is dropped unraised, with the process.
        ExitSignal::raise_or_drop(process, |p| &p.end, status);
    }

    /// Releases what the process holds while it runs (see the module docs); the second call
    /// finds nothing left. Every object is dropped after the lock that held it is released.
    /// Interrupts are on (from `ended`, and asserted by `drop`).
    fn release(&self) {
        let live = self.live.lock().take();
        if live.is_some() {
            self.job.remove_process(self.pid);
        }
        // Every handle leaves the table at once, under its lock; the table that replaces it stays
        // empty (the process's threads have all ended and a thread made now is refused, see
        // `start_created`; or nothing holds the process any more). Then the observations made
        // through each handle are cancelled, handle by handle, with no table lock held (see
        // `wait::cancel_observers`): each cancel is one walk of one observer list, so no stretch
        // with interrupts off grows with how many handles the process held (invariant L7). And
        // everything is dropped after.
        let handles = core::mem::replace(&mut *self.handles.lock(), HandleTable::new(&self.job));
        handles.for_each(|h, object| {
            drop(wait::cancel_observers(object, self.pid, h));
        });
        drop(handles);
        let space = self.space.lock().take();
        drop(space);
        drop(live);
    }
}

/// Panics unless interrupts are enabled: an address-space lock is never taken with them off
/// (see the `space` field of [`Process`]). A plain `assert!`, not a `debug_assert!`: the kernel
/// is built in release mode, ktests included, and the check is one `pushf`.
fn assert_interrupts_on() {
    assert!(
        interrupts::are_enabled(),
        "process: address-space lock taken with interrupts off"
    );
}

impl Drop for Process {
    /// A process that never ran (dropped before its first thread started) still holds
    /// everything.
    /// Its teardown frees memory and shoots down TLB entries (`tlb`), so it runs with
    /// interrupts on, never under a spinning lock: whoever might drop the last reference to a
    /// process under one moves it out and drops it after unlocking. Asserted (a real `assert!`:
    /// the kernel is built without debug assertions, and the check is one `pushf`).
    fn drop(&mut self) {
        assert!(
            interrupts::are_enabled(),
            "process: torn down with interrupts off"
        );
        self.release();
        // A reaper still raising its `SIG_EXITED` lets go of the signal first, so this drop,
        // not the reaper's, frees it (see `ExitSignal`'s "The raiser's reference").
        ExitSignal::wait_for_raiser(&self.end);
    }
}

/// Why [`spawn`] failed. Nothing it made is left allocated or charged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnError {
    /// The image is not a valid executable for Sumi.
    Elf(ElfError),
    /// The name or the bootstrap names are invalid, or the image's source cannot be read
    /// (`LoadError::Unreadable`: a physical memory object).
    Invalid,
    /// Memory ran out, or the job's limits were reached.
    OutOfMemory,
}

impl From<LoadError> for SpawnError {
    fn from(e: LoadError) -> SpawnError {
        match e {
            LoadError::Elf(e) => SpawnError::Elf(e),
            LoadError::OutOfMemory => SpawnError::OutOfMemory,
            LoadError::Unreadable => SpawnError::Invalid,
        }
    }
}

impl From<SpawnError> for Error {
    fn from(e: SpawnError) -> Error {
        match e {
            SpawnError::Elf(_) | SpawnError::Invalid => Error::Invalid,
            SpawnError::OutOfMemory => Error::NoMemory,
        }
    }
}

/// The stamp on every bootstrap message: the kernel's (pid 0, uid 0, gid 0).
fn kernel_stamp() -> Stamp {
    Identity::ROOT.stamp(0, 0)
}

/// Whether `names` holds `n` distinct names, each of at most `SPAWN_NAME_MAX` bytes and
/// followed by a NUL byte (no bytes at all for no names). Callers check `n` against
/// `SPAWN_MAX_HANDLES` first.
pub fn names_match(names: &[u8], n: usize) -> bool {
    let Some((&0, body)) = names.split_last() else {
        return n == 0 && names.is_empty();
    };
    let names = || body.split(|&b| b == 0);
    let mut count = 0;
    for name in names() {
        if name.len() > SPAWN_NAME_MAX {
            return false;
        }
        count += 1;
    }
    // No name twice (spec §8.5): `Bootstrap::take` could never take the second handle. Only
    // once there are `n` names, so the comparison is quadratic in at most `SPAWN_MAX_HANDLES`.
    count == n
        && names()
            .enumerate()
            .all(|(i, name)| !names().take(i).any(|earlier| earlier == name))
}

/// A process made by [`prepare`], with everything charged (its first thread included), that
/// has not started.
pub struct Prepared {
    process: Arc<Process>,
    thread: UserThread,
    bootstrap: Bootstrap,
}

/// [`prepare_linked`] with no run-time linker to give: a file that names one does not start.
pub fn prepare<S: ElfSource + ?Sized>(
    job: &Arc<Job>,
    elf: &S,
    name: &str,
    identity: Identity,
    nhandles: usize,
    names: &[u8],
    startup_len: usize,
) -> Result<Prepared, SpawnError> {
    prepare_linked(
        job,
        elf,
        None,
        name,
        "",
        identity,
        nhandles,
        names,
        startup_len,
    )
}

/// Makes a process of `job` from the image `elf` holds (read from it as it loads, never copied
/// whole: see `loader`) and, if that file names a run-time linker, from the linker's file
/// `interp` with it, called `name`, with the command line `cmdline` (at most
/// `SPAWN_CMDLINE_MAX` bytes, checked by the caller; charged with the process) and acting as
/// `identity`, whose
/// bootstrap will carry `nhandles` handles named by `names` (one per handle, each followed by
/// a NUL) and then `startup_len` start-up bytes (zero until [`Prepared::startup_mut`] fills
/// them in), but does not start it. Charges, in this order: the process slot, the image (a
/// buffer for its headers while they are read, then the pages it does not share, and a
/// record for each segment it does) and the record of its main
/// stack (whose pages are charged as the program touches them: `loader`), the bootstrap
/// channel and message, the handle table, the process, its first thread
/// (`sched::new_user_thread`). That thread starts at `PRIORITY_DEFAULT`, or at the job's
/// ceiling if that is lower, with its stack pointer at the main stack's top: at the image's
/// entry point with every other register zero, or, for a program with a run-time linker, at
/// the linker's entry point with the address of the program's ELF header in `rsi` and the
/// program's entry point in `rdx` (`loader`, invariant B15). `Invalid` for a name over
/// `SPAWN_NAME_MAX` bytes, names that do
/// not match, or names and start-up bytes past `MSG_MAX_BYTES` together; on any error nothing
/// is left allocated or charged.
///
/// A file refused for a reason its user can act on is logged, since `Invalid` alone does not
/// say why (`kwarn`, tag `user`, `<name>: <reason>`, the reason being `sumi_elf::ElfError`'s
/// own text): one that asks for a main stack over the most (`<name>: asks for a 300 MiB
/// stack; the most is 256 MiB`), and the three of a program with a run-time linker: none was
/// given (`<name>: needs a run-time linker, and none was given`), the one given is no such
/// file (`<name>: its run-time linker is not a position-independent file without a linker of
/// its own`), or the program's own headers are in no segment (`<name>: its headers are not
/// in a loaded segment; a run-time linker could not read them`).
#[allow(clippy::too_many_arguments)]
pub fn prepare_linked<S: ElfSource + ?Sized>(
    job: &Arc<Job>,
    elf: &S,
    interp: Option<&dyn ElfSource>,
    name: &str,
    cmdline: &str,
    identity: Identity,
    nhandles: usize,
    names: &[u8],
    startup_len: usize,
) -> Result<Prepared, SpawnError> {
    let oom = |_| SpawnError::OutOfMemory;
    let slot = Process::reserve(job).map_err(oom)?;
    if name.len() > SPAWN_NAME_MAX
        || cmdline.len() > SPAWN_CMDLINE_MAX
        || nhandles > SPAWN_MAX_HANDLES
        || !names_match(names, nhandles)
        || names.len().saturating_add(startup_len) > MSG_MAX_BYTES
    {
        return Err(SpawnError::Invalid);
    }
    let Loaded {
        space,
        entry,
        linked,
        stack_top,
        ..
    } = loader::load_linked(job, elf, interp).inspect_err(|e| {
        if let LoadError::Elf(
            reason @ (ElfError::NeedsInterpreter
            | ElfError::LinkerNotPlain
            | ElfError::HeadersNotLoaded
            | ElfError::StackTooLarge { .. }),
        ) = e
        {
            kwarn!(tag: "user", "{name}: {reason}");
        }
    })?;
    // The limits were checked above, so only the job's room can fail here.
    let bootstrap =
        Bootstrap::new(job, kernel_stamp(), names, startup_len, nhandles).map_err(oom)?;
    let mut handles = HandleTable::new(job);
    handles
        .insert(Object::Channel(bootstrap.reader()), BOOTSTRAP_RIGHTS)
        .map_err(oom)?;
    let process = Process::new_with_cmdline(
        slot,
        name,
        cmdline,
        elf.image_tag(),
        identity,
        space,
        handles,
    )
    .map_err(oom)?;
    let thread = first_thread(&process, entry, stack_top, linked).ok_or(SpawnError::OutOfMemory)?;
    Ok(Prepared {
        process,
        thread,
        bootstrap,
    })
}

impl Prepared {
    /// The process, not started yet.
    pub fn process(&self) -> &Arc<Process> {
        &self.process
    }

    /// The start-up bytes of its bootstrap message (as many as [`prepare`] was told), to fill
    /// in before it starts.
    pub fn startup_mut(&mut self) -> &mut [u8] {
        self.bootstrap.startup_mut()
    }

    /// The commit check of a spawn: `Invalid` if the process's job, or an ancestor, has been
    /// killed. The process is in its job's list already, so a kill this check misses kills it
    /// (see `job`'s module docs). On error, dropping `self` releases everything.
    pub fn check_job(&self) -> Result<(), SpawnError> {
        if self.process.job.is_killed() {
            return Err(SpawnError::Invalid);
        }
        Ok(())
    }

    /// Starts the process with `handles` (exactly as many as [`prepare`] was told) in its
    /// bootstrap message, in order. Cannot fail. Returns its pid and the process. If it was
    /// killed meanwhile ([`Process::kill`]), its first thread starts killed and ends at once,
    /// without entering user mode.
    pub fn start(self, handles: impl IntoIterator<Item = (Object, u32)>) -> (u64, Arc<Process>) {
        let Prepared {
            process,
            thread,
            bootstrap,
        } = self;
        bootstrap.send(handles);
        process.start_first(thread, true);
        (process.pid, process)
    }
}

/// Starts a process of `job` from `elf` (see [`prepare`]) with `handles`, named by `names`,
/// in its bootstrap. Returns its pid and the process, which raises `SIG_EXITED` once it has
/// ended and released everything. On error the handles are dropped.
pub fn spawn(
    job: &Arc<Job>,
    elf: &[u8],
    name: &str,
    identity: Identity,
    handles: alloc::vec::Vec<(Object, u32)>,
    names: &[u8],
) -> Result<(u64, Arc<Process>), SpawnError> {
    let prepared = prepare(job, elf, name, identity, handles.len(), names, 0)?;
    prepared.check_job()?;
    Ok(prepared.start(handles))
}

/// [`spawn`] from any source, with `interp` as the run-time linker of a program that names
/// one (see [`prepare_linked`]): what the `spawn` system call does, without a caller.
#[cfg(feature = "ktest")]
pub fn spawn_linked<S: ElfSource + ?Sized>(
    job: &Arc<Job>,
    elf: &S,
    interp: Option<&dyn ElfSource>,
    name: &str,
    handles: alloc::vec::Vec<(Object, u32)>,
    names: &[u8],
) -> Result<(u64, Arc<Process>), SpawnError> {
    let prepared = prepare_linked(
        job,
        elf,
        interp,
        name,
        "",
        Identity::ROOT,
        handles.len(),
        names,
        0,
    )?;
    prepared.check_job()?;
    Ok(prepared.start(handles))
}

/// Starts `elf` in `job` as root, with the debug log as its only bootstrap handle.
#[cfg(feature = "ktest")]
pub fn spawn_with_log(
    job: &Arc<Job>,
    elf: &[u8],
    name: &str,
) -> Result<(u64, Arc<Process>), SpawnError> {
    use crate::object::DEBUG_LOG_RIGHTS;
    spawn(
        job,
        elf,
        name,
        Identity::ROOT,
        alloc::vec![(Object::DebugLog, DEBUG_LOG_RIGHTS)],
        b"debug_log\0",
    )
}

/// A process's first thread, entering ring 3 at `rip` with stack pointer `rsp`, 0 in `rdi`
/// and `linked` in `rsi` and `rdx` (`Loaded::linked`: zeros but for a program with a
/// run-time linker), at `PRIORITY_DEFAULT` or the job's ceiling if that is lower. `None` if
/// there is no room.
fn first_thread(
    process: &Arc<Process>,
    rip: u64,
    rsp: u64,
    linked: [u64; 2],
) -> Option<UserThread> {
    let priority = sched::PRIORITY_DEFAULT.min(process.job.effective_max_priority());
    let [rsi, rdx] = linked;
    sched::new_user_thread(process.clone(), rip, rsp, [0, rsi, rdx], priority)
}

/// Starts a joinable first thread in `process`, made by hand with [`Process::new`] (no ELF
/// image, no bootstrap), entering ring 3 at `rip` with stack pointer `rsp`, as
/// [`Prepared::start`] does. `None` if there is no room for the thread.
#[cfg(feature = "ktest")]
pub fn start_thread(process: &Arc<Process>, rip: u64, rsp: u64) -> Option<ThreadId> {
    let thread = first_thread(process, rip, rsp, [0, 0])?;
    Some(process.start_first(thread, false))
}

/// Runs `elf` in `job` (see [`spawn_with_log`]) and waits for it to end; returns how.
#[cfg(feature = "ktest")]
pub fn run_program(job: &Arc<Job>, elf: &[u8], name: &str) -> ExitStatus {
    let (_, process) = spawn_with_log(job, elf, name).expect("the program loads");
    process.wait_exit()
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};

    use crate::arch::interrupts;

    use sumi_abi::{JobLimits, KILL_BY_MANAGE, SIG_PEER_CLOSED, SIG_READABLE, VMO_FROZEN_RIGHTS};

    use super::*;
    use crate::arch::{percpu, smp};
    use crate::klog::{self, kinfo};
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::object::channel::{self, END_RIGHTS, End, Message};
    use crate::object::memory::MemoryObject;
    use crate::object::wait::WaiterList;
    use crate::object::{DEBUG_LOG_RIGHTS, JOB_RIGHTS};
    use crate::sched::ExitStatus::{Exited, Killed};
    use crate::sched::ThreadState;
    use crate::time;
    use crate::user::{
        TEST_BLOCKER_ELF, TEST_CHAN_STORM_ELF, TEST_EXIT_ZERO_ELF, TEST_FPU_TLS_ELF,
        TEST_HANDLE_RULES_ELF, TEST_HOARDER_ELF, TEST_PINGPONG_ELF, TEST_SIMD_FAULT_ELF,
        TEST_SPAWN_FAULT_ELF, TEST_SPAWN_RULES_ELF, TEST_SPAWNER_ELF, TEST_SPIN_ELF,
        TEST_THREAD_STORM_ELF, test_hooks,
    };

    const KILLED: ExitStatus = Killed {
        vector: KILL_BY_MANAGE,
    };

    fn child_job(limits: JobLimits) -> crate::object::job::LiveJob {
        Job::new_child(&Job::root(), limits, false).expect("room for a job")
    }

    /// A memory object charged to `job` holding `elf`, frozen (`test_hooks::code_file`), and
    /// the rights a program that starts it through `spawn` is given: it runs only code, and
    /// without `MAP` the loader copies it, as before (phase 7.8 Task 4).
    fn elf_object(job: &Arc<Job>, elf: &[u8]) -> (Object, u32) {
        (
            Object::Memory(test_hooks::code_file(job, elf)),
            test_hooks::COPIED_CODE_RIGHTS,
        )
    }

    /// Sleeps until `done` holds; panics after five seconds. (Sleeps, not yields: this
    /// thread's kernel level would keep the CPU from the user threads it waits for.)
    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let start = time::nanos_since_boot();
        while !done() {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < 5_000_000_000,
                "timed out waiting until {what}"
            );
            sched::sleep(1_000_000);
        }
    }

    /// Waits at most a second for `process` to end; returns how it did.
    fn wait_ended(process: &Arc<Process>) -> Option<ExitStatus> {
        wait_ended_within(process, 1_000_000_000)
    }

    /// Waits at most `ns` for `process` to end; returns how it did.
    fn wait_ended_within(process: &Arc<Process>, ns: u64) -> Option<ExitStatus> {
        let me = Waitable::Process(process.clone());
        wait::wait_one(&me, SIG_EXITED, wait::deadline_after(ns)).ok()?;
        process.status()
    }

    /// Starts `n` `spin` processes in `job`.
    fn spinners(job: &Arc<Job>, n: usize) -> Vec<Arc<Process>> {
        (0..n)
            .map(|_| {
                spawn(job, TEST_SPIN_ELF, "spin", Identity::ROOT, vec![], b"")
                    .expect("spin loads")
                    .1
            })
            .collect()
    }

    /// Kills each of `spinners` and waits for it to end.
    fn kill_all(spinners: &[Arc<Process>]) {
        for s in spinners {
            s.kill();
        }
        for s in spinners {
            assert_eq!(wait_ended(s), Some(KILLED));
        }
    }

    /// Every core that is up, by bit.
    fn every_core() -> u64 {
        (1 << smp::cores()) - 1
    }

    /// Sets the level of `process`'s first thread the way `thread_set_priority` does (the
    /// job's ceiling applies).
    fn set_level(process: &Process, level: u64) {
        let t = sched::lookup(process.thread_id()).expect("the process's thread is running");
        crate::user::syscalls::thread::set_priority(&t, level).expect("a level within the ceiling");
    }

    /// Waits until the thread of `process` is blocked.
    fn wait_blocked(process: &Process) {
        wait_until("the process blocks", || {
            sched::thread_state(process.thread_id()) == Some(ThreadState::Blocked)
        });
    }

    /// Runs the spawner in a job of its own with `job` (with `job_rights`) to spawn into;
    /// returns how it ended and its log.
    fn run_spawner(job: &Arc<Job>, job_rights: u32) -> (ExitStatus, alloc::string::String) {
        let parent = child_job(JobLimits::UNLIMITED);
        let mut status = None;
        let log = klog::capture(|| {
            let handles = vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (
                    Object::Job(crate::object::job::LiveJob::new(job.clone())),
                    job_rights,
                ),
                elf_object(&parent, TEST_HANDLE_RULES_ELF),
                elf_object(&parent, TEST_SPIN_ELF),
            ];
            let names = b"debug_log\0job\0elf\0spin_elf\0";
            let (_, spawner) = spawn(
                &parent,
                TEST_SPAWNER_ELF,
                "spawner",
                Identity::ROOT,
                handles,
                names,
            )
            .expect("the spawner loads");
            status = Some(spawner.wait_exit());
        });
        // Everything it held went with it, the children's process handles included.
        assert_eq!(parent.usage(), JobLimits::default());
        (status.expect("it ran"), log)
    }

    ktest!(user_spawns_user, {
        let job = child_job(JobLimits::UNLIMITED);
        let (status, log) = run_spawner(&job, JOB_RIGHTS);
        assert_eq!(
            status,
            Exited(0),
            "number of the first check that failed (negative: the spawn's error); log:\n{log}"
        );
        assert!(log.contains("handle_rules start"), "log:\n{log}");
        assert!(log.contains("spawner child exited with 0"), "log:\n{log}");
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(spawn_reads_an_image_larger_than_the_spawners_heap, {
        // Task 3b (ruling T3-C1): the spawner's job may hold 256 KiB of kernel heap in all, and
        // the memory object it spawns from is 1 MiB (`handle_rules`, then zeros). A spawn that
        // copied the whole object into the spawner's heap could not (`NoMemory`); the loader
        // reads the headers and each page's bytes from the object itself.
        const SPAWNER_HEAP: u64 = 256 << 10;
        const IMAGE_OBJECT: u64 = 1 << 20;
        const _: () = assert!(IMAGE_OBJECT >= 4 * SPAWNER_HEAP);
        let holder = child_job(JobLimits::UNLIMITED);
        let big = MemoryObject::create(&holder, IMAGE_OBJECT).expect("room for the object");
        big.write(0, TEST_HANDLE_RULES_ELF).expect("in range");
        assert!(TEST_HANDLE_RULES_ELF.len() as u64 <= IMAGE_OBJECT);
        // Handed over as code (phase 7.8 Task 4), and copied: no `MAP`.
        big.freeze().expect("a new object freezes");
        let parent = child_job(JobLimits {
            kernel_bytes: SPAWNER_HEAP,
            ..JobLimits::UNLIMITED
        });
        let job = child_job(JobLimits::UNLIMITED);
        let mut status = None;
        let log = klog::capture(|| {
            let handles = vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Job(job.clone()), JOB_RIGHTS),
                (Object::Memory(big), test_hooks::COPIED_CODE_RIGHTS),
                elf_object(&holder, TEST_SPIN_ELF),
            ];
            let (_, spawner) = spawn(
                &parent,
                TEST_SPAWNER_ELF,
                "spawner",
                Identity::ROOT,
                handles,
                b"debug_log\0job\0elf\0spin_elf\0",
            )
            .expect("the spawner loads");
            status = Some(spawner.wait_exit());
        });
        assert_eq!(
            status,
            Some(Exited(0)),
            "number of the first check that failed (negative: the spawn's error); log:\n{log}"
        );
        assert!(log.contains("spawner child exited with 0"), "log:\n{log}");
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(parent.usage(), JobLimits::default());
    });

    ktest!(prepare_refuses_a_physical_object, {
        // Final review item 11 (Task 3b M3): device memory is never read by the kernel, so a
        // process is never made from it (`SYS_SPAWN` refuses it first; the loader's read is
        // refused too), and nothing is left charged.
        use crate::arch::pci;
        use crate::object::dma::tests::DISK;

        // The virtio disk's BAR 4, as `memory`'s physical-object test: no live object holds it.
        let low = pci::config_read(DISK, 0x20, 4).expect("BAR 4");
        let high = pci::config_read(DISK, 0x24, 4).expect("BAR 5");
        let bar = (u64::from(high) << 32) | u64::from(low & !0xF);
        let holder = child_job(JobLimits::UNLIMITED);
        let mmio = MemoryObject::create_physical(&holder, bar, 2 * 4096).expect("not held");
        assert!(mmio.is_physical());
        let job = child_job(JobLimits::UNLIMITED);
        let made = prepare(&job, &*mmio, "mmio", Identity::ROOT, 0, b"", 0);
        assert_eq!(made.err(), Some(SpawnError::Invalid));
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(spawn_needs_spawn_right, {
        let job = child_job(JobLimits::UNLIMITED);
        let (status, log) = run_spawner(&job, JOB_RIGHTS & !rights::SPAWN);
        assert_eq!(status, Exited(Error::AccessDenied as i64), "log:\n{log}");
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(names_match_counts_and_differ, {
        assert!(names_match(b"", 0));
        assert!(names_match(b"a\0bc\0\0", 3), "one empty name is a name");
        assert!(!names_match(b"a\0b\0", 1) && !names_match(b"a\0b", 2));
        // No name twice, wherever the two are.
        assert!(!names_match(b"a\0a\0", 2));
        assert!(!names_match(b"x\0a\0y\0a\0", 4));
        assert!(!names_match(b"\0\0", 2));
        assert!(names_match(b"a\0ab\0b\0", 3));
    });

    ktest!(spawn_moves_handles_atomically, {
        let parent = child_job(JobLimits::UNLIMITED);
        let job = child_job(JobLimits::UNLIMITED);
        let mut status = None;
        let log = klog::capture(|| {
            // `elf` with `MAP` (it duplicates it with `MAP` alone), and the code authority,
            // to freeze an object of its own (phase 7.8 Task 4).
            let handles = vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Job(job.clone()), JOB_RIGHTS),
                (
                    Object::Memory(test_hooks::code_file(&parent, TEST_EXIT_ZERO_ELF)),
                    VMO_FROZEN_RIGHTS,
                ),
                test_hooks::code_authority(),
            ];
            let (_, rules) = spawn(
                &parent,
                TEST_SPAWN_RULES_ELF,
                "spawn_rules",
                Identity::ROOT,
                handles,
                b"debug_log\0job\0elf\0code\0",
            )
            .expect("spawn_rules loads");
            status = Some(rules.wait_exit());
        });
        assert_eq!(
            status,
            Some(Exited(0)),
            "number of the first check that failed; log:\n{log}"
        );
        assert!(
            log.contains("spawn_rules listed handles stayed"),
            "log:\n{log}"
        );
        // Its objects without EXECUTE (checks 41 to 45), each refusal logged with the name.
        for what in ["file", "run-time linker"] {
            let line = alloc::format!(
                "user x: its {what} was not handed over as code (the handle has no EXECUTE)\n"
            );
            assert!(log.contains(&line), "no {line:?}; log:\n{log}");
        }
        // No spawn succeeded, and none left anything behind.
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(parent.usage(), JobLimits::default());
    });

    ktest!(spawn_fault_starts_nothing, {
        use crate::user::usercopy::PageChecksOff;
        let parent = child_job(JobLimits::UNLIMITED);
        let job = child_job(JobLimits::UNLIMITED);
        let mut status = None;
        // Without the early checks of `out_process` and the start-up bytes, the spawn faults
        // only when it writes the child's handle, under the table lock, before the child
        // starts, or when it copies the start-up bytes into the bootstrap message it made.
        let checks_off = PageChecksOff::new();
        let log = klog::capture(|| {
            let handles = vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Job(job.clone()), JOB_RIGHTS),
                // A child that ran would spin until killed, so it would still be listed.
                elf_object(&parent, TEST_SPIN_ELF),
            ];
            let (_, faulter) = spawn(
                &parent,
                TEST_SPAWN_FAULT_ELF,
                "spawn_fault",
                Identity::ROOT,
                handles,
                b"debug_log\0job\0elf\0",
            )
            .expect("spawn_fault loads");
            status = Some(faulter.wait_exit());
        });
        drop(checks_off);
        let started = job.pids();
        // Tidy up after a failure (a child that started runs until killed).
        job.kill();
        assert!(started.is_empty(), "the child started: {started:?}");
        assert_eq!(
            status,
            Some(Exited(0)),
            "number of the first check that failed; log:\n{log}"
        );
        assert!(
            log.contains("spawn_fault listed handle stayed\n"),
            "log:\n{log}"
        );
        assert!(
            log.contains("spawn_fault listed handle stayed after the start-up fault"),
            "log:\n{log}"
        );
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(parent.usage(), JobLimits::default());
    });

    ktest!(kill_by_handle, {
        let job = child_job(JobLimits::UNLIMITED);
        let (pid, spinner) =
            spawn(&job, TEST_SPIN_ELF, "spin", Identity::ROOT, vec![], b"").expect("spin loads");
        assert_eq!(job.pids(), vec![pid]);
        // Let it reach user mode and spin there.
        let start = time::nanos_since_boot();
        wait_until("the spinner has run", || {
            time::nanos_since_boot().saturating_sub(start) > 20_000_000
        });
        assert_eq!(spinner.status(), None);
        spinner.kill();
        // It ends at its next entry into the kernel: the timer's, within a time slice.
        let me = Waitable::Process(spinner.clone());
        let ended = wait::wait_one(&me, SIG_EXITED, wait::deadline_after(100_000_000));
        assert_eq!(ended, Ok(SIG_EXITED), "killed within 100 ms");
        drop(me);
        assert_eq!(spinner.status(), Some(KILLED));
        // Killing it again does nothing.
        spinner.kill();
        assert_eq!(spinner.status(), Some(KILLED));
        assert!(job.pids().is_empty());
        drop(spinner);
        // SIG_EXITED comes once the process and its last thread have released what they held,
        // and the reaper holds nothing of either once the handle is closed (invariant J7): the
        // usage is back to nothing at once.
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(exit_seen_with_charges_released, {
        // Invariant J7: whoever sees `SIG_EXITED` and then closes what it held of the process
        // finds the job's usage back at nothing at once. The reaper is held asleep (a ktest
        // pause) right after it raises the signal: before the fix it still held the process's
        // exit signal, and the reaped thread's, both charged to the job, until it woke.
        let job = child_job(JobLimits::UNLIMITED);
        let (_, spinner) =
            spawn(&job, TEST_SPIN_ELF, "spin", Identity::ROOT, vec![], b"").expect("spin loads");
        wait::RAISE_PAUSE_NS.store(300_000_000, Ordering::SeqCst);
        spinner.kill();
        let me = Waitable::Process(spinner.clone());
        let ended = wait::wait_one(&me, SIG_EXITED, wait::deadline_after(5_000_000_000));
        assert_eq!(ended, Ok(SIG_EXITED), "killed within 5 s");
        drop(me);
        assert_eq!(spinner.status(), Some(KILLED));
        drop(spinner);
        let usage = job.usage();
        // Not left armed for another test, whichever way this one went.
        wait::RAISE_PAUSE_NS.store(0, Ordering::SeqCst);
        assert_eq!(usage, JobLimits::default(), "usage right after the close");
    });

    ktest!(kill_while_waiting, {
        let job = child_job(JobLimits::UNLIMITED);
        let (ours, theirs) = channel::create(&Job::root()).expect("room for a channel");
        let (_, blocker) = spawn(
            &job,
            TEST_BLOCKER_ELF,
            "blocker",
            Identity::ROOT,
            vec![(Object::Channel(theirs), END_RIGHTS)],
            b"chan\0",
        )
        .expect("blocker loads");
        // Blocked in `wait_one` with no deadline, on an end nothing will write to.
        wait_blocked(&blocker);
        blocker.kill();
        // Woken, it leaves the wait through the system call boundary and ends there.
        assert_eq!(wait_ended(&blocker), Some(KILLED));
        assert_eq!(ours.signals() & SIG_PEER_CLOSED, SIG_PEER_CLOSED);
        drop(blocker);
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Starts the hoarder in `job` and waits until it has taken hold of everything and blocked
    /// in `port_wait`. Returns it and the end its report came through (charged to the root
    /// job), with the report still unread.
    fn hoard(job: &Arc<Job>) -> (Arc<Process>, Arc<End>) {
        let (ours, theirs) = channel::create(&Job::root()).expect("room for a channel");
        let (_, hoarder) = spawn(
            job,
            TEST_HOARDER_ELF,
            "hoarder",
            Identity::ROOT,
            vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Channel(theirs), END_RIGHTS),
            ],
            b"debug_log\0report\0",
        )
        .expect("the hoarder loads");
        let report = Waitable::Channel(ours.clone());
        let ready = wait::wait_one(&report, SIG_READABLE, wait::deadline_after(5_000_000_000));
        assert_eq!(
            ready.map(|s| s & SIG_READABLE),
            Ok(SIG_READABLE),
            "no report; the hoarder ended as {:?}",
            hoarder.status()
        );
        wait_blocked(&hoarder);
        (hoarder, ours)
    }

    /// Reads the one message queued for `end`; returns its bytes.
    fn read_one(end: &End) -> Vec<u8> {
        let mut table = HandleTable::new(&Job::root());
        let received = end
            .read(&mut table, 64, 0)
            .map_err(|(e, _)| e)
            .expect("a message");
        received.bytes().to_vec()
    }

    ktest!(exit_releases_everything, {
        // Warm up (see `loader::tests::user_process_frees_its_memory`).
        let (hoarder, ours) = hoard(&child_job(JobLimits::UNLIMITED));
        hoarder.kill();
        assert_eq!(wait_ended(&hoarder), Some(KILLED));
        drop((hoarder, ours));

        let job = child_job(JobLimits::UNLIMITED);
        let (frames, root) = (pmm::free_frames(), Job::root().usage());
        let (hoarder, ours) = hoard(&job);
        let held = job.usage();
        assert!(held.frames > 0 && held.processes == 1, "{held:?}");
        // Blocked in `port_wait`, it is woken and ends.
        hoarder.kill();
        assert_eq!(wait_ended(&hoarder), Some(KILLED));
        // Everything is released by the time SIG_EXITED is raised, but the process object,
        // which goes with the last reference to it.
        assert!(job.pids().is_empty());
        drop(hoarder);
        // The unread report, in a queue the hoarder never held, is charged to the job that
        // created the channel (the root's, here), not the writer's (spec §7.4): the hoarder's
        // job is empty, and the root pays until it is read.
        assert_eq!(job.usage(), JobLimits::default());
        let root_job = Job::root();
        let (unread, held) = (root_job.usage().kernel_bytes, heap::held(&root_job));
        assert_eq!(read_one(&ours), b"ready");
        // Read, it gives back the root's pages it alone kept (none, if it shared them).
        let freed = held - heap::held(&root_job);
        assert!(freed <= Message::headroom(b"ready".len(), 0));
        assert_eq!(unread - root_job.usage().kernel_bytes, freed);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(ours.signals() & SIG_PEER_CLOSED, SIG_PEER_CLOSED);
        drop(ours);
        assert_eq!(Job::root().usage(), root);
        assert_eq!(pmm::free_frames(), frames);
    });

    /// The process whose address-space lock [`space_holder`] and [`space_taker`] take.
    static SPACE_OF: IrqSpinLock<Option<Arc<Process>>> = IrqSpinLock::new(None);
    /// Set by the holder once it holds the lock; it lets go once `RELEASE` is set.
    static HOLDING: AtomicBool = AtomicBool::new(false);
    static RELEASE: AtomicBool = AtomicBool::new(false);
    /// Set by the taker once it has the lock.
    static TAKEN: AtomicBool = AtomicBool::new(false);

    /// Thread A: holds the address-space lock, blocking 20 ms at a time (with a deadline),
    /// until told to let go (at most 5 s).
    fn space_holder() {
        let p = SPACE_OF.lock().clone().expect("a process");
        let space = p.space();
        HOLDING.store(true, Ordering::SeqCst);
        let start = time::nanos_since_boot();
        while !RELEASE.load(Ordering::SeqCst)
            && time::nanos_since_boot().saturating_sub(start) < 5_000_000_000
        {
            sched::sleep(20_000_000);
        }
        drop(space);
        drop(p);
    }

    /// Thread B: takes the address-space lock A holds.
    fn space_taker() {
        let p = SPACE_OF.lock().clone().expect("a process");
        let space = p.space();
        TAKEN.store(true, Ordering::SeqCst);
        drop(space);
        drop(p);
    }

    /// A process of `job` with no thread.
    fn bare_process(job: &Arc<Job>) -> Arc<Process> {
        let space = AddressSpace::new_user(job).expect("a PML4 frame");
        let slot = Process::reserve(job).expect("room for a process");
        Process::new(slot, "bare", Identity::ROOT, space, HandleTable::new(job))
            .expect("room for a process")
    }

    ktest!(space_mutex_sleeps, {
        let job = child_job(JobLimits::UNLIMITED);
        let p = bare_process(&job);
        for flag in [&HOLDING, &RELEASE, &TAKEN] {
            flag.store(false, Ordering::SeqCst);
        }
        *SPACE_OF.lock() = Some(p.clone());
        let a = sched::spawn_kernel(space_holder, "space-a").expect("a thread");
        wait_until("A holds the lock", || HOLDING.load(Ordering::SeqCst));
        let b = sched::spawn_kernel(space_taker, "space-b").expect("a thread");
        // Sampled from this (third) thread while A holds the lock: B sleeps for it.
        let start = time::nanos_since_boot();
        let mut blocked = false;
        while time::nanos_since_boot().saturating_sub(start) < 2_000_000_000 {
            if sched::thread_state(b) == Some(ThreadState::Blocked) {
                blocked = true;
                break;
            }
            sched::sleep(1_000_000);
        }
        // And stays asleep: nothing wakes it while A holds the lock.
        let mut samples = [None; 5];
        for s in &mut samples {
            sched::sleep(1_000_000);
            *s = sched::thread_state(b);
        }
        let taken_early = TAKEN.load(Ordering::SeqCst);
        RELEASE.store(true, Ordering::SeqCst);
        assert_eq!(sched::join_within(a, 10_000_000_000), Exited(0));
        assert_eq!(sched::join_within(b, 10_000_000_000), Exited(0));
        let p_held = SPACE_OF.lock().take();
        drop(p_held);
        assert!(blocked, "B never blocked waiting for the lock");
        assert!(
            samples.iter().all(|&s| s == Some(ThreadState::Blocked)),
            "B woke while A held the lock: {samples:?}"
        );
        assert!(!taken_early, "B took the lock while A held it");
        assert!(TAKEN.load(Ordering::SeqCst), "B took the lock after A");
        drop(p);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(threads_spread, {
        // Eight spinning processes for 200 ms: each new thread goes to the least loaded core,
        // and idle cores steal, so every core runs some.
        let job = child_job(JobLimits::UNLIMITED);
        let spinners = spinners(&job, 8);
        sched::sleep(200_000_000);
        let ran: Vec<u64> = spinners
            .iter()
            .map(|s| sched::ran_on(s.thread_id()).expect("the spinner is running"))
            .collect();
        kill_all(&spinners);
        // Where each ended (recorded when its thread is reaped). A killed spinner that was
        // queued may be stolen and run once more elsewhere on its way out, so this adds cores
        // to the ones seen before the kills.
        let ended = spinners.iter().fold(0, |m, s| {
            m | 1 << s.ended_on().expect("the spinner's thread was reaped")
        });
        let all = ran.iter().fold(0, |m, r| m | r);
        kinfo!(tag: "sched", "8 spinners ran on cores {all:#b}, ended on {ended:#b}");
        assert_eq!(
            all | ended,
            every_core(),
            "the cores the spinners ran on: {ran:?}"
        );
        drop(spinners);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(switch_handoff_stress, {
        // Spec §6.3: two processes bounce 2000 messages over a channel pair, each blocking
        // until the other's arrives: each is woken from the other's core, often while it is
        // still switching out on its own (the `on_cpu` rule queues it there). Two spinners
        // keep two cores busy, and this thread, at the kernel level, keeps taking its own core
        // in bursts longer than a tick: whatever it preempts there is queued, and a core left
        // idle by a blocked bouncer steals it, so threads keep moving between cores. The count
        // is exact, and nothing hangs.
        let job = child_job(JobLimits::UNLIMITED);
        let migrations = sched::MIGRATIONS.load(Ordering::Relaxed);
        let placed_on_cpu = sched::PLACED_ON_CPU.load(Ordering::Relaxed);
        // Every switch away from a thread that blocked starts only after 500 µs (longer than
        // the other bouncer takes to run and answer): the answer's wake-up from another core
        // mostly finds the thread blocked but still on its core, its registers not yet saved.
        sched::HANDOFF_DELAY_NS.store(500_000, Ordering::Relaxed);
        let busy = spinners(&job, 2);
        let (a, b) = channel::create(&job).expect("room for a channel");
        let bouncers = [(a, &b"first\0"[..]), (b, &b"second\0"[..])].map(|(end, name)| {
            spawn(
                &job,
                TEST_PINGPONG_ELF,
                "pingpong",
                Identity::ROOT,
                vec![(Object::Channel(end), END_RIGHTS)],
                name,
            )
            .expect("pingpong loads")
            .1
        });
        let tick = 1_000_000_000 / u64::from(crate::time::TIMER_HZ);
        let start = time::nanos_since_boot();
        while bouncers.iter().any(|p| p.status().is_none()) {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < 60_000_000_000,
                "the bouncers did not finish within 60 s"
            );
            // A burst of a tick and a half on this core, then a short sleep.
            let burst = time::nanos_since_boot();
            while time::nanos_since_boot().saturating_sub(burst) < tick + tick / 2 {
                core::hint::spin_loop();
            }
            sched::sleep(1_000_000);
        }
        sched::HANDOFF_DELAY_NS.store(0, Ordering::Relaxed);
        // 1000 received each.
        for p in &bouncers {
            assert_eq!(wait_ended(p), Some(Exited(1000)), "a bouncer failed");
        }
        kill_all(&busy);
        let moved = sched::MIGRATIONS.load(Ordering::Relaxed) - migrations;
        let placed = sched::PLACED_ON_CPU.load(Ordering::Relaxed) - placed_on_cpu;
        kinfo!(tag: "sched", "switch_handoff_stress: {moved} migrations, {placed} woken while switching out");
        assert!(moved > 0, "no thread changed cores");
        assert!(placed > 0, "no wake-up found a thread still switching out");
        drop((busy, bouncers));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(priority_wakes_within_a_tick, {
        // Four spinners at 16 fill the cores; a blocker at 24 waits with a deadline D. Its
        // core's tick finds D passed within a tick and preempts the spinner there for it at
        // once, so it runs (and reads the clock) within a tick of D, plus a tick of slack.
        let job = child_job(JobLimits::UNLIMITED);
        let busy = spinners(&job, 4);
        for s in &busy {
            set_level(s, 16);
        }
        // Spread over the cores (an idle core steals a second spinner from a busy one).
        wait_until("the spinners are on every core", || {
            busy.iter()
                .filter_map(|s| sched::last_cpu(s.thread_id()))
                .fold(0, |m, c| m | 1 << c)
                == every_core()
        });
        let (ours, theirs) = channel::create(&job).expect("room for a channel");
        let (_, blocker) = spawn(
            &job,
            TEST_BLOCKER_ELF,
            "blocker",
            Identity::ROOT,
            vec![(Object::Channel(theirs), END_RIGHTS)],
            b"timed\0",
        )
        .expect("blocker loads");
        set_level(&blocker, 24);
        // The go-ahead, now that it runs at 24.
        let mut m = Message::new(&ours, Identity::ROOT.stamp(1, 1), 2, 0).expect("room");
        m.bytes_mut().copy_from_slice(b"go");
        ours.write(m, &mut HandleTable::new(&job), &[])
            .expect("the go-ahead");
        let report = Waitable::Channel(ours.clone());
        let ready = wait::wait_one(&report, SIG_READABLE, wait::deadline_after(5_000_000_000));
        assert_eq!(
            ready.map(|s| s & SIG_READABLE),
            Ok(SIG_READABLE),
            "no report; the blocker ended as {:?}",
            blocker.status()
        );
        drop(report);
        let bytes = read_one(&ours);
        assert_eq!(wait_ended(&blocker), Some(Exited(0)));
        let field =
            |i: usize| u64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().expect("16 bytes"));
        let (deadline, woke) = (field(0), field(1));
        let tick = 1_000_000_000 / u64::from(crate::time::TIMER_HZ);
        let late = woke.saturating_sub(deadline);
        kinfo!(tag: "sched", "the blocker at 24 woke {late} ns after its deadline");
        assert!(
            woke >= deadline,
            "woke at {woke}, before its deadline {deadline}"
        );
        assert!(
            late <= 2 * tick,
            "woke {late} ns after its deadline: more than a tick and a tick of slack"
        );
        kill_all(&busy);
        drop((busy, blocker, ours));
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// The list the tick check's waiter W waits on, and the condition it waits for.
    static TICK_LIST: WaiterList = WaiterList::new();
    static TICK_GO: AtomicBool = AtomicBool::new(false);
    /// The hog H stops once set (and after 5 s anyway).
    static TICK_STOP: AtomicBool = AtomicBool::new(false);
    /// The core W blocked on, and the core it ran on once woken (`u32::MAX`: not yet).
    static TICK_BLOCKED_ON: AtomicU32 = AtomicU32::new(u32::MAX);
    static TICK_RAN_ON: AtomicU32 = AtomicU32::new(u32::MAX);
    /// When W ran once woken.
    static TICK_RAN_AT: AtomicU64 = AtomicU64::new(0);

    /// W: waits on [`TICK_LIST`] until [`TICK_GO`], recording the cores it blocked and ran on.
    fn tick_waiter() {
        // Interrupts stay off from reading the core to blocking on it, and from the wake-up to
        // reading the core it runs on.
        interrupts::without_interrupts(|| {
            TICK_BLOCKED_ON.store(percpu::index(), Ordering::SeqCst);
            while !matches!(
                sched::block_on(&[&TICK_LIST], None, || TICK_GO
                    .load(Ordering::SeqCst)
                    .then_some(())),
                sched::Wake::Ready(())
            ) {}
            TICK_RAN_ON.store(percpu::index(), Ordering::SeqCst);
            TICK_RAN_AT.store(time::nanos_since_boot(), Ordering::SeqCst);
        });
    }

    /// H: holds its core at the kernel level until [`TICK_STOP`] (at most 5 s).
    fn tick_hog() {
        let start = time::nanos_since_boot();
        while !TICK_STOP.load(Ordering::SeqCst)
            && time::nanos_since_boot().saturating_sub(start) < 5_000_000_000
        {
            core::hint::spin_loop();
        }
    }

    /// One run of `tick_check_steals_from_a_busy_core`'s setup: W was stolen from C, and
    /// ran elsewhere, before H stopped (asserted); returns how long after its wake-up W ran.
    /// `None` if the setup did not hold when W was woken: H was not running on C just before
    /// the wake-up or when W had run (another thread of the kernel's level had C for a tick,
    /// or H was stolen while the spinners spread, a race known since phase 7c). W's wake-up
    /// then meets a core that does not run a higher level, and the run shows nothing about
    /// the tick check either way, so nothing is asserted of it but that everything ends.
    fn tick_check_once() -> Option<u64> {
        // Spec §6.4: a ready thread never waits more than a tick while some core runs a lower
        // level. Only the tick check can deliver that here:
        // - W (at 24) is blocked on core C, which then runs H, a kernel-level hog;
        // - spinners at 16 fill every other core, so no core is ever idle (no idle stealing);
        // - W is woken onto C (C runs 32 >= 24 and no core is idle), where nothing is kicked
        //   (C runs a higher level), and it would wait for H to stop;
        // - the next tick of any spinner's core sees 24 ready elsewhere above its 16 and
        //   steals W.
        for flag in [&TICK_GO, &TICK_STOP] {
            flag.store(false, Ordering::SeqCst);
        }
        for c in [&TICK_BLOCKED_ON, &TICK_RAN_ON] {
            c.store(u32::MAX, Ordering::SeqCst);
        }
        TICK_RAN_AT.store(0, Ordering::SeqCst);
        // W goes to an idle core (this one is busy) and blocks there: that core is C.
        let w = sched::spawn_kernel(tick_waiter, "tick-waiter").expect("a thread");
        wait_until("W blocks", || {
            sched::thread_state(w) == Some(ThreadState::Blocked)
                && TICK_BLOCKED_ON.load(Ordering::SeqCst) != u32::MAX
        });
        let c = TICK_BLOCKED_ON.load(Ordering::SeqCst);
        sched::set_priority(&sched::lookup(w).expect("W is registered"), 24);
        // H takes C (idle: it runs H at once).
        let h = sched::spawn_kernel_on(c, tick_hog, "tick-hog").expect("a thread");
        wait_until("H runs on C", || sched::running_on(h) == Some(c));
        // Three spinners at 16 on the other cores: two go to the idle ones, the third to this
        // one (it runs whenever this thread sleeps). None goes to C, which comes after this
        // core among the busy ones.
        let job = child_job(JobLimits::UNLIMITED);
        let busy = spinners(&job, smp::cores() as usize - 1);
        for s in &busy {
            set_level(s, 16);
        }
        let others = every_core() & !(1 << c);
        wait_until("the spinners fill the other cores", || {
            busy.iter()
                .filter_map(|s| sched::last_cpu(s.thread_id()))
                .fold(0, |m, core| m | 1 << core)
                == others
        });
        let steals = sched::STEALS.load(Ordering::Relaxed);
        // The setup holds only while H has C: read just before the wake-up, and again once W
        // has run (H spins until `TICK_STOP`, set below).
        let hog_before = sched::running_on(h);
        let woken_at = time::nanos_since_boot();
        TICK_GO.store(true, Ordering::SeqCst);
        TICK_LIST.wake_all();
        // Sleeping: this core runs its spinner meanwhile, so no core is idle.
        wait_until("W runs", || TICK_RAN_ON.load(Ordering::SeqCst) != u32::MAX);
        let hog_after = sched::running_on(h);
        let ran_on = TICK_RAN_ON.load(Ordering::SeqCst);
        let waited = TICK_RAN_AT.load(Ordering::SeqCst).saturating_sub(woken_at);
        let hog_done = TICK_STOP.swap(true, Ordering::SeqCst);
        assert_eq!(sched::join_within(h, 10_000_000_000), Exited(0));
        assert_eq!(sched::join_within(w, 10_000_000_000), Exited(0));
        kill_all(&busy);
        drop(busy);
        assert_eq!(job.usage(), JobLimits::default());
        if hog_before != Some(c) || hog_after != Some(c) {
            kinfo!(tag: "sched", "the tick check's setup did not hold: H ran on {hog_before:?}, then {hog_after:?}, not on core {c} (W ran on core {ran_on})");
            return None;
        }
        kinfo!(tag: "sched", "the tick check ran W on core {ran_on} {waited} ns after its wake-up");
        assert!(!hog_done, "H stopped first");
        assert_ne!(ran_on, c, "W ran on C, where H runs");
        assert!(
            sched::STEALS.load(Ordering::Relaxed) > steals,
            "W was not stolen"
        );
        Some(waited)
    }

    ktest!(tick_check_steals_from_a_busy_core, {
        // The steal and the core are checked strictly in every run. The time is what tells
        // "stolen at a tick" from "waited for H" (up to 5 s), and under TCG the host can
        // preempt the guest's virtual cores and stretch it: one failure at 8.2 ms against
        // 8 ms was seen beside the consoles boot. So the run is repeated, up to three times,
        // and passes if one is within two ticks; a scheduler that never steals at a tick fails
        // the steal assertion, and one that steals late fails all three. A run whose setup
        // did not hold (`None`: H lost C before the wake-up) is one of the three and shows
        // nothing: the test still needs one run that held and was in time.
        let tick = 1_000_000_000 / u64::from(crate::time::TIMER_HZ);
        let mut waits = [None; 3];
        for (run, wait) in waits.iter_mut().enumerate() {
            *wait = tick_check_once();
            match *wait {
                Some(waited) if waited <= 2 * tick => return,
                Some(waited) => {
                    kinfo!(tag: "sched", "tick check run {run}: W waited {waited} ns, more than two ticks");
                }
                None => {}
            }
        }
        panic!(
            "no run of three showed W stolen within two ticks while cores ran level 16: \
             {waits:?} (ns waited; None: the setup did not hold)"
        );
    });

    /// One run of `kill_reaches_other_core`: a spinner in ring 3 is seen running on another
    /// core and killed. It must end within 3 ticks, whatever happened (asserted). Returns
    /// whether the run showed the reschedule IPI: the spinner ended on the core it was seen
    /// on, and that core's `RESCHEDULE_IPIS` count went up.
    fn kill_other_core_once() -> bool {
        let job = child_job(JobLimits::UNLIMITED);
        let busy = spinners(&job, 1);
        let spinner = &busy[0];
        let mut on = None;
        wait_until("the spinner runs on another core", || {
            on = sched::running_on(spinner.thread_id()).filter(|&c| c != sched::this_core());
            on.is_some()
        });
        let on = on.expect("the spinner's core");
        let ipis = sched::RESCHEDULE_IPIS[on as usize].load(Ordering::Relaxed);
        let tick = 1_000_000_000 / u64::from(crate::time::TIMER_HZ);
        let start = time::nanos_since_boot();
        spinner.kill();
        let ended = wait_ended_within(spinner, 3 * tick);
        let took = time::nanos_since_boot().saturating_sub(start);
        let ended_on = spinner.ended_on();
        let taken = sched::RESCHEDULE_IPIS[on as usize].load(Ordering::Relaxed) > ipis;
        kinfo!(tag: "sched", "a kill on core {on} took {took} ns (ended on {ended_on:?}, reschedule IPI taken there: {taken})");
        assert_eq!(ended, Some(KILLED), "not ended within 3 ticks ({took} ns)");
        drop(busy);
        assert_eq!(job.usage(), JobLimits::default());
        ended_on == Some(on) && taken
    }

    ktest!(kill_reaches_other_core, {
        // A spinner in ring 3 on another core never enters the kernel by itself: the kill
        // reaches it through a reschedule IPI, and it ends within 3 ticks. The bound alone does
        // not tell the IPI from a plain tick (its core's next tick, within 4 ms, would end it
        // too): the real check is that core's `RESCHEDULE_IPIS` count going up.
        //
        // The bound is asserted in every run. The IPI shows only if the spinner is still
        // running in ring 3 on the core it was seen on when the kill is sent: between the
        // look and the kill a tick may put another thread on that core, or the spinner may be
        // in the kernel, and then the kill needs no IPI and sends none, the spinner ends
        // within the bound all the same, and it may end on another core (seen once in about
        // 3 600 runs: `core 0 took no reschedule IPI`). So the run is repeated, up to three
        // times, and passes if one shows the IPI on the spinner's core; a scheduler that
        // never sends one fails all three.
        for run in 0..3 {
            if kill_other_core_once() {
                return;
            }
            kinfo!(tag: "sched", "kill run {run}: the spinner's core took no reschedule IPI, or it ended elsewhere");
        }
        panic!("no run of three showed a reschedule IPI on the spinner's core");
    });

    ktest!(chan_storm, {
        // Eight processes in a ring, each sending 500 numbered messages to the next and
        // receiving as many from the previous (each checks its order), on every core at once.
        const RING: usize = 8;
        let job = child_job(JobLimits::UNLIMITED);
        let (mut writes, mut reads): (Vec<_>, Vec<_>) = (0..RING)
            .map(|_| {
                let (w, r) = channel::create(&job).expect("room for a channel");
                (Some(w), Some(r))
            })
            .unzip();
        let ring: Vec<Arc<Process>> = (0..RING)
            .map(|i| {
                // Process i writes channel i, and reads channel i-1.
                let next = writes[i].take().expect("each write end once");
                let prev = reads[(i + RING - 1) % RING]
                    .take()
                    .expect("each read end once");
                spawn(
                    &job,
                    TEST_CHAN_STORM_ELF,
                    "chan_storm",
                    Identity::ROOT,
                    vec![
                        (Object::Channel(next), END_RIGHTS),
                        (Object::Channel(prev), END_RIGHTS),
                    ],
                    b"next\0prev\0",
                )
                .expect("chan_storm loads")
                .1
            })
            .collect();
        for p in &ring {
            assert_eq!(
                wait_ended_within(p, 60_000_000_000),
                Some(Exited(500)),
                "a ring process did not finish within 60 s, or failed"
            );
        }
        let ended = ring
            .iter()
            .filter_map(|p| p.ended_on())
            .fold(0u64, |m, c| m | 1 << c);
        kinfo!(tag: "sched", "chan_storm: the ring ended on cores {ended:#b}");
        drop(ring);
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Kernel stacks [`thread_storm_survives`] makes and frees before it counts free frames.
    const STORM_WARM_STACKS: usize = 256;

    ktest!(thread_storm_survives, {
        // Spec §11: eight `thread_storm` processes of four threads each, in a ring of channels,
        // for 20 s: channel traffic, futex mutexes, `thread_create`/join, map/unmap, and
        // victims they start and kill, on every core at once. Each exits with 0 only if every
        // check of its own held; then the job's usage is back at zero and no frame is lost.
        //
        // Warm up: the kernel-stack window's page tables stay once made, so first make and
        // free more stacks than the storm can hold at once (8 × (4 threads + a child) + 8
        // victims × 4 threads, plus threads not yet reaped), so that it needs no new one.
        let warm: Vec<_> = (0..STORM_WARM_STACKS)
            .map(|_| crate::mm::kstack::alloc().expect("room for a kernel stack"))
            .collect();
        warm.into_iter().for_each(crate::mm::kstack::free);
        const RING: usize = 8;
        let job = child_job(JobLimits::UNLIMITED);
        let (frames, root) = (pmm::free_frames(), Job::root().usage());
        let elf = test_hooks::code_file(&job, TEST_THREAD_STORM_ELF);
        let (mut writes, mut reads): (Vec<_>, Vec<_>) = (0..RING)
            .map(|_| {
                let (w, r) = channel::create(&job).expect("room for a channel");
                (Some(w), Some(r))
            })
            .unzip();
        let start = time::nanos_since_boot();
        let storm: Vec<Arc<Process>> = (0..RING)
            .map(|i| {
                // Process i writes channel i, and reads channel i-1.
                let next = writes[i].take().expect("each write end once");
                let prev = reads[(i + RING - 1) % RING]
                    .take()
                    .expect("each read end once");
                spawn(
                    &job,
                    TEST_THREAD_STORM_ELF,
                    "thread_storm",
                    Identity::ROOT,
                    vec![
                        (Object::Channel(next), END_RIGHTS),
                        (Object::Channel(prev), END_RIGHTS),
                        (Object::Job(job.clone()), JOB_RIGHTS),
                        (Object::Memory(elf.clone()), test_hooks::COPIED_CODE_RIGHTS),
                        (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    ],
                    b"next\0prev\0job\0elf\0debug_log\0",
                )
                .expect("thread_storm loads")
                .1
            })
            .collect();
        drop(elf);
        for p in &storm {
            assert_eq!(
                wait_ended_within(p, 90_000_000_000),
                Some(Exited(0)),
                "a storm process failed (see its exit code's meaning in the program), or did \
                 not end within 90 s"
            );
        }
        let ms = (time::nanos_since_boot() - start) / 1_000_000;
        let ended = storm
            .iter()
            .filter_map(|p| p.ended_on())
            .fold(0u64, |m, c| m | 1 << c);
        kinfo!(tag: "sched", "thread_storm_survives: ended after {ms} ms, on cores {ended:#b}");
        drop(storm);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(Job::root().usage(), root);
        assert_eq!(pmm::free_frames(), frames);
    });

    ktest!(spawn_fails_without_a_process_slot, {
        let job = child_job(JobLimits {
            processes: 0,
            ..JobLimits::UNLIMITED
        });
        let result = spawn_with_log(&job, TEST_EXIT_ZERO_ELF, "exit_zero");
        assert_eq!(result.err(), Some(SpawnError::OutOfMemory));
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(spawn_fails_without_frames_for_the_kernel_stack, {
        // What one load of the image takes, with its page tables (its stack takes none until
        // it is touched). The image goes to a random address each time (invariant M9), and
        // where it lies across the end of a page table's reach it takes a table more at that
        // level: any load costs from the least, `m`, to `m + 3` (one table more of each of
        // the three levels below the top). So `probe` is somewhere in `m ..= m + 3`, and so
        // is what the spawns below will need. Every cap here holds for all of those (rule E1:
        // a bound, where the count depends on the placement).
        let probe = child_job(JobLimits::UNLIMITED);
        let loaded = loader::load(&probe, TEST_EXIT_ZERO_ELF).expect("it loads");
        let image = probe.usage().frames;
        drop(loaded);
        assert!(image > 0);
        let kstack = crate::mm::kstack::STACK_SIZE / 4096;
        const SPREAD: u64 = 3;
        const { assert!(crate::mm::kstack::STACK_SIZE / 4096 > 3 * SPREAD) };
        // Room for the image wherever it lands (at most `m + 3 <= image + 3`), but not for
        // the kernel stack after it (`image + 2 * 3 < m + kstack`): fails cleanly.
        let job = child_job(JobLimits {
            frames: image + 2 * SPREAD,
            ..JobLimits::UNLIMITED
        });
        let result = spawn_with_log(&job, TEST_EXIT_ZERO_ELF, "exit_zero");
        assert_eq!(result.err(), Some(SpawnError::OutOfMemory));
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
        // With the kernel stack, the image at its worst, and 13 frames for the pages of its
        // stack it touches and their page tables (at most 6), it runs.
        let job = child_job(JobLimits {
            frames: image + kstack + 16,
            ..JobLimits::UNLIMITED
        });
        assert_eq!(
            run_program(&job, TEST_EXIT_ZERO_ELF, "exit_zero"),
            Exited(0)
        );
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Starts `fpu_tls` in `job` with `seed`; returns the process and the end its report
    /// comes back on.
    fn fpu_tls(job: &Arc<Job>, seed: u64) -> (Arc<Process>, Arc<End>) {
        fpu_tls_args(job, &seed.to_le_bytes())
    }

    /// [`fpu_tls`], asked to hold halfway until told to go on (see the program).
    fn fpu_tls_held(job: &Arc<Job>, seed: u64) -> (Arc<Process>, Arc<End>) {
        let mut args = [0u8; 16];
        args[..8].copy_from_slice(&seed.to_le_bytes());
        args[8..].copy_from_slice(&1u64.to_le_bytes());
        fpu_tls_args(job, &args)
    }

    /// Starts `fpu_tls` in `job` with `args` as its one message.
    fn fpu_tls_args(job: &Arc<Job>, args: &[u8]) -> (Arc<Process>, Arc<End>) {
        let (ours, theirs) = channel::create(job).expect("room for a channel");
        let mut m = Message::new(&ours, Identity::ROOT.stamp(1, 1), args.len(), 0).expect("room");
        m.bytes_mut().copy_from_slice(args);
        ours.write(m, &mut HandleTable::new(job), &[])
            .expect("the seed");
        let (_, process) = spawn(
            job,
            TEST_FPU_TLS_ELF,
            "fpu_tls",
            Identity::ROOT,
            vec![
                (Object::Channel(theirs), END_RIGHTS),
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
            ],
            b"args\0debug_log\0",
        )
        .expect("fpu_tls loads");
        (process, ours)
    }

    /// The set of cores (a bit mask) `fpu_tls` reported on `ours`, once it has exited with 0.
    fn fpu_tls_cores(process: &Arc<Process>, ours: &End) -> u64 {
        assert_eq!(
            wait_ended_within(process, 120_000_000_000),
            Some(Exited(0)),
            "fpu_tls failed (see its exit code's meaning in the program), or did not end \
             within 120 s"
        );
        let report = read_one(ours);
        u64::from_le_bytes(report[..].try_into().expect("an 8-byte report"))
    }

    /// Moves `p`'s thread, which runs rounds without blocking for long, onto this core T for
    /// 10 ms and then off it for 10 ms (see [`fpu_state_is_per_process`]); returns T and the
    /// core it was first seen running on off T. Leaves it at level 16.
    fn move_between_cores(p: &Arc<Process>) -> (u32, u32) {
        let id = p.thread_id();
        // Every other core runs a kernel-level occupier; raised to 24, above the other
        // processes, `p` runs on T whenever this thread sleeps (a core running lower steals it
        // from an occupied core's queue within a tick).
        let occupied = sched::occupy_other_cores();
        let t = occupied.core();
        set_level(p, 24);
        // (Seen from this thread, which runs on T only while `p` does not.)
        wait_until("it comes to T", || sched::last_cpu(id) == Some(t));
        sched::sleep(10_000_000);
        drop(occupied);
        // Now this thread holds T at the kernel level, so `p` runs elsewhere: on an idle core, or
        // stolen by a core running level 16.
        let start = time::nanos_since_boot();
        let mut other = None;
        let mut since = 0;
        loop {
            let now = time::nanos_since_boot();
            assert!(
                now.saturating_sub(start) < 5_000_000_000,
                "it never ran off core {t}"
            );
            if other.is_none() {
                other = sched::running_on(id).filter(|&c| c != t);
                since = now;
            } else if now.saturating_sub(since) > 10_000_000 {
                break;
            }
            core::hint::spin_loop();
        }
        set_level(p, 16);
        (t, other.expect("found above"))
    }

    ktest!(fpu_state_is_per_process, {
        // Spec §8.4: six processes, each with its own XMM values, MXCSR rounding bits and FS
        // base, share four cores; each checks its state 20 000 times across yields, preemption,
        // short sleeps and moves between cores. Equal-level busy threads on full cores need not
        // migrate (spec §6.4), so moving is not required of each process, but across all six
        // some thread must have been saved on one core and restored on another (ruling S6).
        //
        // So that the test does not hang on chance (ruling S24), the first process holds
        // halfway, going on with its rounds, while this test moves it: first onto this core T
        // (every other core held at the kernel level, and it raised to 24 above the others),
        // then off it (this thread spinning on T at the kernel level, and the cores that run
        // level 16 stealing it within a tick, spec §6.4). It checks its state every round
        // throughout, so it must have checked it on T and on another core.
        let job = child_job(JobLimits::UNLIMITED);
        // Distinct seeds whose rounding bits (0x6000) take every value.
        let seeds = [0x0001, 0x2002, 0x4003, 0x6004, 0x2005, 0x4006];
        let running: Vec<_> = seeds
            .iter()
            .enumerate()
            .map(|(i, &seed)| {
                if i == 0 {
                    fpu_tls_held(&job, seed)
                } else {
                    fpu_tls(&job, seed)
                }
            })
            .collect();
        let (held, held_end) = &running[0];
        let note = Waitable::Channel(held_end.clone());
        let ready = wait::wait_one(&note, SIG_READABLE, wait::deadline_after(30_000_000_000));
        assert_eq!(
            ready.map(|s| s & SIG_READABLE),
            Ok(SIG_READABLE),
            "the held process never held; it ended as {:?}",
            held.status()
        );
        drop(note);
        assert_eq!(read_one(held_end), b"hold");
        let moved = (smp::cores() >= 2).then(|| move_between_cores(held));
        let mut m = Message::new(held_end, Identity::ROOT.stamp(1, 1), 2, 0).expect("room");
        m.bytes_mut().copy_from_slice(b"go");
        held_end
            .write(m, &mut HandleTable::new(&job), &[])
            .expect("the go-ahead");
        let cores: Vec<u64> = running
            .iter()
            .map(|(process, ours)| fpu_tls_cores(process, ours))
            .collect();
        let counts: Vec<u32> = cores.iter().map(|c| c.count_ones()).collect();
        kinfo!(tag: "sched", "fpu_state_is_per_process: distinct cores per process {counts:?}, the held one moved {moved:?}");
        if let Some((t, _)) = moved {
            assert!(
                cores[0] & 1 << t != 0 && cores[0] & !(1 << t) != 0,
                "the held process did not check its state both on core {t} and off it: {:#x}",
                cores[0]
            );
        }
        assert!(
            counts.iter().any(|&n| n >= 2) || smp::cores() < 2,
            "no fpu_tls process ran on two cores: {cores:#x?}"
        );
        drop(running);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(simd_fault_kills_only_its_process, {
        // An unmasked SSE divide-by-zero is #XM (19), an x87 one #MF (16), in ring 3: each
        // kills its own process through the ordinary user-fault path, while an `fpu_tls`
        // running beside them keeps its state and exits with 0.
        //
        // QEMU's TCG emulation never raises #XM: it only sets MXCSR's flag, and `simd_fault`
        // then exits with 2. Under TCG that is what the SSE case must do (the #XM path is the
        // same code as #MF's); anywhere else it must be killed for #XM.
        let job = child_job(JobLimits::UNLIMITED);
        let (bystander, ours) = fpu_tls(&job, 0x6007);
        let (_, sse) = spawn_with_log(&job, TEST_SIMD_FAULT_ELF, "simd_fault").expect("loads");
        let (_, x87) = spawn(
            &job,
            TEST_SIMD_FAULT_ELF,
            "simd_fault",
            Identity::ROOT,
            // Any object will do as the `x87` flag.
            vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
            ],
            b"debug_log\0x87\0",
        )
        .expect("loads");
        #[cfg(target_arch = "aarch64")]
        let sse_expected = if crate::arch::context::traps_divide_by_zero() {
            Killed { vector: 19 }
        } else {
            Exited(2)
        };
        #[cfg(target_arch = "x86_64")]
        let sse_expected = if crate::arch::cpu::under_tcg() {
            kinfo!(tag: "user", "under QEMU TCG, which never raises #XM: the SSE case only sets ZE");
            Exited(2)
        } else {
            Killed { vector: 19 }
        };
        assert_eq!(wait_ended_within(&sse, 10_000_000_000), Some(sse_expected));
        assert_eq!(
            wait_ended_within(&x87, 10_000_000_000),
            Some(if cfg!(target_arch = "aarch64") {
                sse_expected
            } else {
                Killed { vector: 16 }
            })
        );
        fpu_tls_cores(&bystander, &ours);
        drop((bystander, ours, sse, x87));
        assert_eq!(job.usage(), JobLimits::default());
    });
}
