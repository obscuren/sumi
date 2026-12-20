//! Jobs: the tree every process belongs to, with resource limits and accounting.
//!
//! # Apps
//!
//! Every job has an id ([`Job::id`]: from a counter, the root's 1, never reused in a boot) and
//! belongs to an **app** ([`Job::app`], hardening spec §4.6): a job made as a new app (and the
//! root) is its own, any other is in its parent's. The kernel stamps the app on every message a
//! process sends, and services count allowances per app, so starting processes or sub-jobs
//! inside one gets a program no fresh ones. Who may start an app (`rights::APP` on the parent's
//! handle) is `job_create`'s check.
//!
//! # Accounting
//!
//! Whatever the kernel takes on behalf of a process is charged *before* it is taken, to the
//! process's job; if the charge does not fit, nothing is charged and the caller gets
//! `NoMemory` without allocating. Frames, process slots and threads are charged by
//! [`Job::charge`]: the returned [`Charge`] lives inside the object it pays for and releases
//! exactly what it holds when it is dropped, so every charge is released once, when its object
//! dies. Kernel heap (`KernelBytes`) is charged by the heap itself, in whole pages: the
//! objects a system call builds for a job are allocated in a charging scope for it, from the
//! job's own slab pages, and the job is charged each page while it holds it (see "Jobs" in
//! `mm::heap`: a scope first charges its headroom, the most pages it can take). A charge holds
//! its job, and so do a job's heap pages, so a job outlives everything charged to it.
//!
//! Each job keeps two counters per [`ChargeKind`] (spec §4.2):
//! - its **usage**, the real use of its whole subtree, raised and lowered at every level to the
//!   root by every charge and release; it is what `job_usage` reports;
//! - its **claim** (`claimed`): its direct charges plus, for each child job, the larger of the
//!   child's claim and the child's **reserve** (`JobLimits::reserve_kernel_bytes` and
//!   `reserve_frames`; 0 for processes and threads). It is what the job's cap limits.
//!
//! A charge of `a` at a job raises its claim by `a`; it passes up to the parent only what the
//! job's larger-of (its claim or its reserve) rises by, which is nothing while it stays inside
//! its reserve; and so on up, stopping at the first level where nothing is passed. At every
//! level reached the claim must stay within that job's cap (the root's cap is the pool), or
//! the charge is refused and nothing changes. A release walks the same way down. Making a job
//! with a reserve is the same walk, of the reserve, starting at its parent; refused if it does
//! not fit (`NoMemory`), and `Invalid` if a reserve is above the job's own cap for its kind.
//! The job's death (see "Death") walks the reserve back down: from then on the job claims of
//! its parent only its claim, what is still charged inside it. So a charge inside a job's
//! reserve never fails for want of room above the job while it lives, no other job can take
//! reserved memory, and caps may sum past the machine. A claim is never below the
//! usage, so a cap holds the usage too.
//!
//! The claim walk runs under one global lock, [`ACCOUNTS`], a leaf `IrqSpinLock`: a check
//! pass up the levels the charge reaches, then an apply pass, so a refusal has nothing to undo.
//! A per-level compare-and-swap could not undo a raise when a higher level refuses: another
//! charge may have moved the level meanwhile, and the larger-of makes the amount passed up
//! depend on where it stood. Each pass is at most [`JOB_DEPTH_MAX`] + 1 levels, and nothing
//! is taken, allocated or dropped under the lock, so a charge can be made under any other
//! lock, with interrupts off, and in the deferred-work thread. The usages are atomics,
//! updated past the lock after the claim was granted and before it is given back, so a usage
//! never passes its job's claim at rest.
//!
//! The root job's limits leave some kernel heap and frames for the kernel itself (see
//! [`Job::init_root`]), so user actions can exhaust neither.
//!
//! Every user thread, a process's first one included, is one unit of `Threads`, charged with
//! its kernel stack and released once it is reaped (`sched::new_user_thread`).
//!
//! # Priority ceilings
//!
//! A job also has a priority ceiling (`JobLimits::max_priority`): no thread of a process in
//! its subtree is set above the lowest ceiling of the job and its ancestors
//! ([`Job::effective_max_priority`]; the root's is `PRIORITY_MAX`), and a process's first
//! thread starts at that ceiling if it is below `PRIORITY_DEFAULT`. Lowering a ceiling does not
//! move threads already above it: it is a limit on `thread_set_priority`.
//!
//! A job's own bookkeeping is charged too. Its lists of processes and of child jobs are linked
//! lists, so each entry is an allocation of its own, made and freed with the process or job it
//! names, in the same charging scope: a child job (its `Arc` and its entry) is allocated for its
//! parent ([`JOB_HEADROOM`]), and a process's entry for its own job, with the process
//! ([`PID_ENTRY_HEADROOM`]). So a job's usage returns to where it was once a process or child
//! job it gained is gone (a child job once its last page has let go of it, through the
//! deferred-work thread), but for pages that other objects still share.
//!
//! # The tree
//!
//! A job holds its parent; its lists hold its children and processes only weakly, so a job
//! lives while a handle, a process, a child or a charge holds it. The tree is at most
//! [`JOB_DEPTH_MAX`] levels deep below the root, which bounds every walk down it (and the
//! chain of drops when a leaf goes).
//!
//! # Death
//!
//! A job is alive while something holds it: a [`LiveJob`] (every job handle holds one, and so
//! does whoever made the job), a process in its list, or a child job still alive. It dies when
//! the last of them goes ([`Job::let_go`]), or when it is killed, whatever still holds it; the
//! first of the two counts ([`Job::retire`], once). Death gives its reserves back at once, and
//! the job stops holding its parent, which may die of it in turn (at most [`JOB_DEPTH_MAX`]
//! levels, each one claims walk). Pages and charges it still has keep their claim until they
//! go, and its `Arc` lives on until its last page lets go of it (see "Locks"): so a dead
//! job's reserve is never held up by its heap, and a job closed and made again at once fits
//! where it fitted before. Only the root (never dies) and kernel tests make a `LiveJob` of a
//! job they already hold; one made of a dead job does not bring its reserve back.
//!
//! # Killing
//!
//! [`Job::kill`] marks the job and every job below it killed, for good, and kills their
//! processes. No process starts in a killed subtree afterwards (ruling R22): a spawn registers
//! its process in its job's list first ([`Job::add_process`], when the process is made) and
//! checks [`Job::is_killed`] (the job and its ancestors) only at its commit; `kill` sets each
//! job's flag while it holds that job's list lock, then walks that list. The flag is an atomic,
//! so the check reads it without a lock; the store's place inside the lock is what pairs it
//! with the spawn. Either the spawn's insertion into the list (under the same lock) came
//! first, and the walk, which takes the lock after the store, finds the process and kills it
//! (before it starts, if need be: see `Process::kill`); or the store came first, and the
//! release of the lock after it happens before the insertion, so before the check, which then
//! sees the flag and fails the spawn. `job_create` does the same: the new job is listed first,
//! then checked.
//!
//! The root job cannot be killed by a system call (`job_kill` refuses it, spec §8.4); the
//! kernel never kills it either.
//!
//! A killed job takes no new charges where a charge can come from outside it: a quota's
//! memory objects (`quota`) and the messages queued in a channel it created (`channel`) are
//! charged by [`Job::charge_live`], which refuses a killed job. Everything else is charged by
//! its own processes, which the kill ends. A channel write checks for each message, so the
//! check takes no lock: it reads each ancestor's flag.
//!
//! Walks down the subtree ([`Job::kill`], [`Job::for_each_pid`], [`Job::find_process`], and a
//! suspend token's, see "Suspending") take a job's list a few entries at a time ([`BATCH`])
//! under its lock, and do their work after releasing it: an object found through a weak entry
//! may be dropped by the walk, and its `Drop` takes the lock of the list it is in. Entries are
//! taken in increasing order of a key (the pid, or the child's place in its parent's list), so
//! a walk visits once every entry present throughout, whatever is added or removed meanwhile.
//!
//! A process list's batch is found by scanning the list for the smallest pids past the last
//! batch ([`next_batch`]), so a hold grows with the job's processes. Children are listed in
//! increasing key order, in a list of their own ([`Children`]) in which each child finds its
//! entry in constant time ([`Job::entry`]): a walk keeps the last child of a batch it could
//! upgrade, which stays listed while held, and the next batch starts right after that child's
//! entry. A child whose upgrade fails is dying (its `Drop` waits for this lock to unlist it):
//! the walk that finds it unlists it then and there, so no later batch passes it again. Each
//! hold of a lists lock in a children walk looks at no more than [`BATCH`] entries.
//!
//! # Suspending
//!
//! A [`SuspendToken`] (`job_suspend`, spec §12.7) stops a job's subtree: while it lives, no
//! thread of a process there runs user code. Each job counts the tokens that hold it
//! (`suspended`): its own and every ancestor's, kept in every job of the subtree, so a thread's
//! check is one load of its own job's count (`sched::stop_if_suspended`, at every return to
//! user mode). Making a token walks the subtree ([`Job::suspend_walk`]): each job's count goes
//! up by one, and the walk notes the cores whose running thread belongs to a job it raised
//! (`sched::cores_running`: one load per core). After the walk each core noted, but the
//! caller's, is sent one reschedule IPI, the IPI a kill sends (`sched::interrupt_cores`), so a
//! thread in user mode there enters the kernel at once and stops; one not running then passes
//! a boundary before it next runs user code. No process or thread is walked. The token's
//! `Drop` walks the subtree again: each count goes down by one, and a
//! job whose count reaches 0 wakes its `resumed` list, where its stopped threads wait. A kill
//! always wins: a stopped thread waits killably, and a killed one leaves the stop and ends.
//!
//! A child job made while its parent is suspended starts with the parent's count, taken under
//! the parent's lists lock as it is listed, which is where a walk raises (or lowers) the
//! parent's count too. A walk must not count a job twice (once by the copy, once by its own
//! step) or miss one: so each child is listed with a key from its parent's counter (`added`,
//! counted under the lock), and a walk, having stepped the parent, visits only the children
//! listed before that step. One listed after it copied the stepped count already. The same
//! rule for both walks of a token gives each job of the subtree exactly one step up and one
//! step down, whatever children come and go meanwhile, and the walks of other tokens commute
//! with it.
//!
//! The walks run in thread context, with interrupts on (a token's `Drop` asserts it): one
//! job's lists lock at a time, a batch of entries per hold, as `kill` walks. A token's last
//! handle closes in a system call (`handle_close`), in its holder's teardown
//! (`Process::release`, in the reaper, after the handle table's lock), or where a message or a
//! spawn that carried it is dropped, never under a spinning lock (invariant L5); never in the
//! deferred-work thread, which drops no handle's object.
//!
//! # Locks
//!
//! A job's lists lock is a leaf but for the heap's: nothing is taken under it, and nothing is
//! dropped under it but a process's entry being unlinked (a child's is freed after it), whose free
//! may give back the last object of a heap page (the heap's lock, then the accounts lock to release
//! that page's charge, and for a job's last page the heap's list of jobs to release: leaves that
//! take nothing). It is never taken in interrupt context: the drops that unlink a process or a
//! child job (and release the charges that hold a job) all run in thread context, the deferred-work
//! thread's among them (`sched::deferred`). A job's `Drop` (which takes its parent's lists lock)
//! never runs inside a free: a job's last page hands its reference to the deferred-work thread.
//!
//! [`ACCOUNTS`] is a leaf too: charging and releasing take it alone, for one walk of the claims
//! (see "Accounting"), from under whatever their caller holds, a job's lists lock included
//! (a free there); nothing is taken under it. No charge is made or released in interrupt
//! context. A job's death takes it once a level and nothing else, so a holder goes (a handle
//! dropped, a process unlisted) under any lock too, a job's lists lock aside: a process is
//! unlisted first, then lets go.

use alloc::boxed::Box;
use alloc::collections::LinkedList;
use alloc::sync::{Arc, Weak};
use core::fmt;
use core::ops::Deref;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use sumi_abi::{Error, JOB_DEPTH_MAX, JobLimits, PRIORITY_MAX};

use super::wait::WaiterList;
use crate::mm::{heap, pmm};
use crate::sync::IrqSpinLock;
use crate::user::process::Process;

/// What a [`Charge`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeKind {
    /// Kernel heap memory, in bytes.
    KernelBytes,
    /// Physical 4 KiB frames.
    Frames,
    /// Processes.
    Processes,
    /// User threads, a process's first thread included.
    Threads,
}

/// How many kinds of [`ChargeKind`] there are.
const KINDS: usize = 4;

/// Kernel heap kept back from the root job, for the kernel's own use.
const KERNEL_HEAP_RESERVE: u64 = 8 << 20;
/// Frames kept back from the root job, for the kernel's own use.
const KERNEL_FRAME_RESERVE: u64 = 1024;

/// The smallest kernel-bytes cap a job may have: a job holds whole heap pages, about one per
/// size class it uses, and an operation needs its headroom free (see `mm::heap`'s "Jobs").
pub const KERNEL_BYTES_MIN: u64 = sumi_abi::JOB_KERNEL_BYTES_MIN;

/// The headroom of a linked-list entry holding a `T`: its node (two links and the element).
pub const fn entry_headroom<T>() -> u64 {
    heap::box_headroom::<(usize, usize, T)>()
}

/// The headroom a child job needs of its parent: the job itself in its `Arc`, and its entry
/// in the parent's list of children.
const JOB_HEADROOM: u64 = heap::arc_headroom::<Job>() + heap::box_headroom::<ChildEntry>();

/// The headroom of a process's entry in its job's list of processes.
pub const PID_ENTRY_HEADROOM: u64 = entry_headroom::<(u64, Weak<Process>)>();

/// How many entries of a job's list a walk takes at a time (see the module docs).
const BATCH: usize = 8;

/// A node of the job tree.
pub struct Job {
    parent: Option<Arc<Job>>,
    /// This job's id: from [`NEXT_ID`], the root's 1, never reused in a boot.
    id: u64,
    /// The app this job belongs to (hardening spec §4.6): its own id if it started one (the
    /// root, or a job made with `new_app`), else its parent's app. Fixed for its life.
    app: u64,
    /// Levels below the root (which is 0); at most [`JOB_DEPTH_MAX`].
    depth: usize,
    /// The caps, indexed by `ChargeKind as usize`; `u64::MAX` is no cap beyond the parent's.
    /// Each limits the job's claim (see "Accounting" in the module docs).
    limits: [u64; KINDS],
    /// The job's own priority ceiling (`u64::MAX`: the parent's); see
    /// [`Job::effective_max_priority`].
    max_priority: u64,
    /// Usage of the whole subtree, indexed like `limits`.
    usage: [AtomicU64; KINDS],
    /// The job's own reserves, indexed like `limits` (0 for processes and threads), each at
    /// most its cap; claimed at the parent from before the job is made until it dies
    /// ([`Job::retire`]).
    reserve: [u64; KINDS],
    /// What keeps the job alive (see "Death" in the module docs): its [`LiveJob`]s, its
    /// listed processes, and its child jobs not yet dead. When the last goes, the job dies.
    holders: AtomicUsize,
    /// Set once, under [`ACCOUNTS`], when the job dies ([`Job::retire`]); from then on it
    /// claims of its parent only its claim, not its reserve.
    retired: AtomicBool,
    /// The job's claims, indexed like `limits`: its direct charges plus, for each child, the
    /// larger of the child's claim and its reserve. Changed only under [`ACCOUNTS`] (see
    /// "Accounting" in the module docs).
    claimed: [AtomicU64; KINDS],
    /// Set by [`Job::kill`], while it holds `lists`' lock, and never cleared; read without a
    /// lock (see "Killing" in the module docs).
    killed: AtomicBool,
    /// How many suspend tokens hold this job: its own and every ancestor's, kept in every job
    /// of the subtree (see "Suspending" in the module docs). Its threads run no user code
    /// while it is above 0.
    suspended: AtomicU32,
    /// The threads of its processes stopped while it is suspended (`sched::stop_if_suspended`);
    /// woken when `suspended` drops to 0.
    resumed: WaiterList,
    /// Its entry in its parent's list of children ([`Children`]): null until it is listed (and
    /// for the root), then fixed until its `Drop` frees it. Set before the parent's lists lock
    /// that links the entry is let go, and read under that lock.
    entry: AtomicPtr<ChildEntry>,
    lists: IrqSpinLock<Lists>,
    /// The heap's part: the job's own slab pages (see `mm::heap`'s "Jobs").
    pub(crate) slabs: heap::JobSlabs,
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Job")
            .field("id", &self.id())
            .field("app", &self.app())
            .field("usage", &self.usage())
            .finish_non_exhaustive()
    }
}

/// The processes and child jobs of a job; each entry is paid for by what it names.
struct Lists {
    /// The live processes in this job (not in its children), with their pids.
    processes: LinkedList<(u64, Weak<Process>)>,
    /// The child jobs, oldest first, each with its key: the value of `added` when it was
    /// listed.
    children: Children,
    /// How many children were ever listed, plus 1: the next child's key. Keys start at 1 (a
    /// walk starts after key 0) and only go up, so a walk can tell the children listed before
    /// a point from those listed after (see "Suspending" in the module docs).
    added: u64,
}

/// A child job's entry in its parent's list of children ([`Children`]): allocated with the
/// child (charged to the parent), freed by the child's `Drop` once it is out of the list. Read
/// and written only under the parent's lists lock.
struct ChildEntry {
    /// The value of the parent's `added` when the child was listed.
    key: u64,
    job: Weak<Job>,
    prev: *mut ChildEntry,
    next: *mut ChildEntry,
    /// Whether it is in the list: a walk unlists a dying child's entry, which its `Drop` then
    /// leaves alone.
    listed: bool,
}

/// A batch of a children walk ([`Job::next_children`]): each entry looked at, with its child,
/// or `None` if the child was dying.
type ChildBatch = [Option<Option<Arc<Job>>>; BATCH];

/// A job's children, in the order they were listed (so by increasing key): a doubly linked
/// list of [`ChildEntry`]s, each reached from its child ([`Job::entry`]), so a child leaves in
/// constant time and a walk goes on from a child it holds (see "Killing" in the module docs).
/// Linking and unlinking allocate and free nothing.
struct Children {
    first: *mut ChildEntry,
    last: *mut ChildEntry,
}

// SAFETY: the entries are reached only under the lists lock that holds the list (and by their
// child's `Drop`, once out of it).
unsafe impl Send for Children {}

impl Children {
    const fn new() -> Children {
        Children {
            first: ptr::null_mut(),
            last: ptr::null_mut(),
        }
    }

    /// Links `entry` at the end.
    ///
    /// # Safety
    ///
    /// `entry` is valid, in no list, and stays valid until it is unlinked.
    unsafe fn push_back(&mut self, entry: *mut ChildEntry) {
        // SAFETY: valid, and ours (the caller's contract); `last`, if any, is in this list.
        unsafe {
            (*entry).prev = self.last;
            (*entry).next = ptr::null_mut();
            (*entry).listed = true;
            match self.last.is_null() {
                true => self.first = entry,
                false => (*self.last).next = entry,
            }
        }
        self.last = entry;
    }

    /// Unlinks `entry`.
    ///
    /// # Safety
    ///
    /// `entry` is in this list.
    unsafe fn unlink(&mut self, entry: *mut ChildEntry) {
        // SAFETY: `entry` and its neighbours are in this list (the caller's contract).
        unsafe {
            let (prev, next) = ((*entry).prev, (*entry).next);
            match prev.is_null() {
                true => self.first = next,
                false => (*prev).next = next,
            }
            match next.is_null() {
                true => self.last = prev,
                false => (*next).prev = prev,
            }
            (*entry).prev = ptr::null_mut();
            (*entry).next = ptr::null_mut();
            (*entry).listed = false;
        }
    }
}

static ROOT: spin::Once<Arc<Job>> = spin::Once::new();

/// The next job id. Only ever goes up (64 bits never wrap in a boot), so no id is reused; the
/// root, made first, takes 1. `Relaxed`: only uniqueness matters, which the atomic add alone
/// gives; nothing else is ordered by it.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Serialises every walk of the claims (see "Accounting" in the module docs). A leaf: nothing
/// is taken, allocated or dropped under it.
static ACCOUNTS: IrqSpinLock<()> = IrqSpinLock::new(());

impl Job {
    /// A job below `parent` (none: the root), with a fresh id; it starts a new app if
    /// `new_app` or it is the root, else it is in `parent`'s.
    fn new(parent: Option<Arc<Job>>, limits: JobLimits, new_app: bool) -> Job {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let app = match &parent {
            Some(p) if !new_app => p.app,
            _ => id,
        };
        Job {
            id,
            app,
            depth: parent.as_ref().map_or(0, |p| p.depth + 1),
            parent,
            limits: [
                limits.kernel_bytes,
                limits.frames,
                limits.processes,
                limits.threads,
            ],
            max_priority: limits.max_priority,
            usage: [const { AtomicU64::new(0) }; KINDS],
            reserve: [limits.reserve_kernel_bytes, limits.reserve_frames, 0, 0],
            claimed: [const { AtomicU64::new(0) }; KINDS],
            holders: AtomicUsize::new(0),
            retired: AtomicBool::new(false),
            killed: AtomicBool::new(false),
            suspended: AtomicU32::new(0),
            resumed: WaiterList::new(),
            entry: AtomicPtr::new(ptr::null_mut()),
            lists: IrqSpinLock::new(Lists {
                processes: LinkedList::new(),
                children: Children::new(),
                added: 1,
            }),
            slabs: heap::JobSlabs::new(),
        }
    }

    /// Creates the root job, with every resource left once the kernel's reserve is set aside:
    /// the kernel heap less 8 MiB, and the frames free now less 1024; and the priority ceiling
    /// `PRIORITY_MAX`. Call once, at boot.
    pub fn init_root() -> &'static Arc<Job> {
        assert!(ROOT.get().is_none(), "job: init_root called twice");
        let limits = JobLimits {
            kernel_bytes: heap::HEAP_SIZE - KERNEL_HEAP_RESERVE,
            frames: (pmm::free_frames() as u64).saturating_sub(KERNEL_FRAME_RESERVE),
            processes: u64::MAX,
            threads: u64::MAX,
            max_priority: PRIORITY_MAX,
            reserve_kernel_bytes: 0,
            reserve_frames: 0,
        };
        ROOT.call_once(|| Arc::new(Job::new(None, limits, true)))
    }

    /// The root job.
    pub fn root() -> Arc<Job> {
        ROOT.get().expect("job: used before init_root").clone()
    }

    /// A new job below `parent` with `limits` (each cap counts the new job's whole subtree, on
    /// top of every ancestor's cap). It is allocated for `parent`, in a charging scope of
    /// [`JOB_HEADROOM`] charged before anything is allocated, and its reserves are claimed at
    /// `parent` (and passed up from there as any charge is) until it dies (see "Death" in the
    /// module docs); the caller holds it through the returned [`LiveJob`]. `Invalid` if
    /// `parent` or an ancestor has been killed, if a reserve is above the new job's own cap for
    /// its kind, or if its kernel-bytes cap is below [`KERNEL_BYTES_MIN`]; `NoMemory` if the
    /// headroom or a reserve does not fit, or if `parent` is [`JOB_DEPTH_MAX`] levels below the
    /// root already.
    ///
    /// With `new_app` the job starts a new app ([`Job::app`] is its own id), else it is in
    /// `parent`'s. Whether the caller may start one (`rights::APP`) is the system call's check.
    pub fn new_child(
        parent: &Arc<Job>,
        limits: JobLimits,
        new_app: bool,
    ) -> Result<LiveJob, Error> {
        if parent.is_killed() {
            return Err(Error::Invalid);
        }
        if limits.reserve_kernel_bytes > limits.kernel_bytes
            || limits.reserve_frames > limits.frames
            || limits.kernel_bytes < KERNEL_BYTES_MIN
        {
            return Err(Error::Invalid);
        }
        if parent.depth >= JOB_DEPTH_MAX {
            return Err(Error::NoMemory);
        }
        // The job and its list entry are allocated for `parent`, its entry before the list's
        // lock is taken (linked under it without allocating).
        let (child, entry) = heap::charging(parent, JOB_HEADROOM, || {
            // The reserves, before the job exists: from here on its death gives them back.
            let reserves = [
                (ChargeKind::KernelBytes, limits.reserve_kernel_bytes),
                (ChargeKind::Frames, limits.reserve_frames),
            ];
            for (i, &(kind, amount)) in reserves.iter().enumerate() {
                if let Err(e) = parent.raise_claimed(kind, amount, false) {
                    for &(kind, amount) in &reserves[..i] {
                        parent.lower_claimed(kind, amount);
                    }
                    return Err(e);
                }
            }
            // A holder of `parent` until it dies (`retire`), counted before it can die.
            parent.holders.fetch_add(1, Ordering::Relaxed);
            let child = LiveJob::new(Arc::new(Job::new(Some(parent.clone()), limits, new_app)));
            let entry = Box::new(ChildEntry {
                key: 0,
                job: Arc::downgrade(&child),
                prev: ptr::null_mut(),
                next: ptr::null_mut(),
                listed: false,
            });
            Ok((child, entry))
        })??;
        {
            let mut lists = parent.lists.lock();
            let mut entry = entry;
            entry.key = lists.added;
            let entry = Box::into_raw(entry);
            // Before the lock is let go: a walk reaches the child only under it. From here on
            // the child's `Drop` frees the entry.
            child.entry.store(entry, Ordering::Relaxed);
            // SAFETY: `entry` is new, in no list, and freed only by the child's `Drop`, which
            // unlists it first under this lock.
            unsafe { lists.children.push_back(entry) };
            lists.added += 1;
            // Listed with the parent's count, under the lock that orders it with every suspend
            // walk's step at the parent: a walk that stepped the parent before this sees a key
            // past its point and leaves the child alone, one that steps it after visits the
            // child (see "Suspending" in the module docs). No one else sees the child yet.
            // SeqCst: as every access to the counts.
            child
                .suspended
                .store(parent.suspended.load(Ordering::SeqCst), Ordering::SeqCst);
        }
        // Listed first, then checked again (see the module docs): a kill that this check
        // misses walks `parent`'s children later and marks this one.
        if parent.is_killed() {
            // Dropped with no lock held: it dies, giving its reserves back, and leaves the list
            // again and releases its cost once its last page goes.
            drop(child);
            return Err(Error::Invalid);
        }
        Ok(child)
    }

    /// This job's id, unique for the boot (the root's is 1).
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The id of the app this job belongs to: of the job that started it (see [`Job::new`]).
    /// The kernel stamps it on every message a process in this job sends.
    pub fn app(&self) -> u64 {
        self.app
    }

    /// Whether this is the root job.
    pub fn is_root(&self) -> bool {
        self.parent.is_none()
    }

    /// Whether this job or an ancestor has been killed ([`Job::kill`]). Takes no lock (see
    /// "Killing" in the module docs).
    pub fn is_killed(&self) -> bool {
        let mut level = Some(self);
        while let Some(job) = level {
            // SeqCst: pairs with the store in `kill` (see `charge_live`); a spawn's check is
            // ordered by the list lock besides.
            if job.killed.load(Ordering::SeqCst) {
                return true;
            }
            level = job.parent.as_deref();
        }
        false
    }

    /// Charges `amount` of `kind` to `job`: its claim and the claims the walk reaches, then the
    /// usage of `job` and every ancestor; or nothing, `NoMemory`, if a claim would pass its
    /// job's cap (see "Accounting" in the module docs). Dropping the returned charge releases
    /// it.
    pub fn charge(job: &Arc<Job>, kind: ChargeKind, amount: u64) -> Result<Charge, Error> {
        job.raise(kind, amount)?;
        Ok(Charge {
            job: job.clone(),
            kind,
            amount,
        })
    }

    /// [`Job::charge`] to a job that may have been killed: `killed` (the caller's error) if
    /// `job` or an ancestor has been. Checked after charging, so a charge that succeeds was
    /// made before the kill marked the job (a kill marks it before anything else), and one
    /// made later is released again at once. `NoMemory` if it does not fit, killed or not.
    /// Takes no lock.
    pub fn charge_live(
        job: &Arc<Job>,
        kind: ChargeKind,
        amount: u64,
        killed: Error,
    ) -> Result<Charge, Error> {
        // Charge, then check, in this order. The flags are stored and loaded `SeqCst`, and the
        // charge's usage updates (its last steps, after the claim) are `AcqRel` read-modify-writes,
        // so the check cannot move above the charge. In the single order of `SeqCst` operations
        // either a flag's store comes first and the check sees it (the charge is dropped, released,
        // on the way out), or the check comes first, and the charge, sequenced before it, was made
        // before the kill marked the job: like any charge made before a kill, it lasts until what
        // it pays for goes. Checking first would let a charge land any time after the kill.
        let charge = Job::charge(job, kind, amount)?;
        if job.is_killed() {
            return Err(killed);
        }
        Ok(charge)
    }

    /// Current usage of this job's subtree (`max_priority` is not a usage: 0).
    pub fn usage(&self) -> JobLimits {
        let [kernel_bytes, frames, processes, threads] =
            self.usage.each_ref().map(|u| u.load(Ordering::Acquire));
        JobLimits {
            kernel_bytes,
            frames,
            processes,
            threads,
            max_priority: 0,
            reserve_kernel_bytes: 0,
            reserve_frames: 0,
        }
    }

    /// The caps in force for this job (what `job_info` reports): each of kernel bytes, frames,
    /// processes and threads the lowest of its own cap and every ancestor's (so at most the
    /// root's pools; `u64::MAX`, "the parent's", never wins against them), `max_priority` the
    /// ceiling in force ([`Job::effective_max_priority`]), and the job's own two reserves.
    /// Walks at most [`JOB_DEPTH_MAX`] levels.
    pub fn caps_in_force(&self) -> JobLimits {
        let mut caps = self.limits;
        let mut level = self.parent.as_deref();
        while let Some(job) = level {
            for (cap, &theirs) in caps.iter_mut().zip(&job.limits) {
                *cap = (*cap).min(theirs);
            }
            level = job.parent.as_deref();
        }
        let [kernel_bytes, frames, processes, threads] = caps;
        JobLimits {
            kernel_bytes,
            frames,
            processes,
            threads,
            max_priority: u64::from(self.effective_max_priority()),
            reserve_kernel_bytes: self.reserve[ChargeKind::KernelBytes as usize],
            reserve_frames: self.reserve[ChargeKind::Frames as usize],
        }
    }

    /// This job's claims (see "Accounting" in the module docs), in the fields of the usages;
    /// the rest 0. Read under [`ACCOUNTS`], so all four are of one instant.
    #[cfg(feature = "ktest")]
    pub fn claimed(&self) -> JobLimits {
        let _accounts = ACCOUNTS.lock();
        let [kernel_bytes, frames, processes, threads] =
            self.claimed.each_ref().map(|c| c.load(Ordering::Relaxed));
        JobLimits {
            kernel_bytes,
            frames,
            processes,
            threads,
            ..JobLimits::default()
        }
    }

    /// This job's own limits.
    pub fn limits(&self) -> JobLimits {
        let [kernel_bytes, frames, processes, threads] = self.limits;
        JobLimits {
            kernel_bytes,
            frames,
            processes,
            threads,
            max_priority: self.max_priority,
            reserve_kernel_bytes: self.reserve[ChargeKind::KernelBytes as usize],
            reserve_frames: self.reserve[ChargeKind::Frames as usize],
        }
    }

    /// The priority ceiling in force for this job's threads: the lowest of its own ceiling and
    /// every ancestor's (`u64::MAX`, "the parent's", never wins against the root's
    /// `PRIORITY_MAX`). Walks at most [`JOB_DEPTH_MAX`] levels.
    pub fn effective_max_priority(&self) -> u8 {
        let mut ceiling = PRIORITY_MAX;
        let mut level = Some(self);
        while let Some(job) = level {
            ceiling = ceiling.min(job.max_priority);
            level = job.parent.as_deref();
        }
        // At most PRIORITY_MAX (31).
        ceiling as u8
    }

    /// The pids of the live processes in this job (not in its children).
    #[cfg(feature = "ktest")]
    pub fn pids(&self) -> alloc::vec::Vec<u64> {
        self.lists
            .lock()
            .processes
            .iter()
            .map(|&(pid, _)| pid)
            .collect()
    }

    /// Records `process`, whose pid is `pid`, as one of this job's. Called in the process's
    /// charging scope, whose headroom has [`PID_ENTRY_HEADROOM`] for the entry; the process calls
    /// [`remove_process`](Job::remove_process) when it dies.
    pub fn add_process(&self, pid: u64, process: Weak<Process>) {
        // A holder while it is listed (see "Death" in the module docs).
        self.holders.fetch_add(1, Ordering::Relaxed);
        self.lists.lock().processes.push_back((pid, process));
    }

    /// Forgets process `pid` (when it dies).
    pub fn remove_process(&self, pid: u64) {
        let removed = remove_first(&mut self.lists.lock().processes, |&(p, _)| p == pid);
        if removed {
            self.let_go();
        }
    }

    /// Calls `f` with each job of this job's subtree, this one first, holding no lock (see the
    /// module docs). Recurses at most [`JOB_DEPTH_MAX`] levels.
    fn for_each_job(self: &Arc<Self>, f: &mut dyn FnMut(&Arc<Job>)) {
        f(self);
        self.for_each_child(u64::MAX, &mut |child| child.for_each_job(f));
    }

    /// Calls `f` with each child of this job listed before key `below` (all: `u64::MAX`), in
    /// the order they were listed, holding no lock: a batch per hold of the lists lock, each
    /// started after the last child the walk holds ([`Job::next_children`]). Visits once every
    /// child listed throughout; skips the dying.
    fn for_each_child(&self, below: u64, f: &mut dyn FnMut(&Arc<Job>)) {
        // The last child visited, held so that it stays listed: the next batch starts after it.
        let mut from: Option<Arc<Job>> = None;
        loop {
            let batch = self.next_children(from.as_ref(), below);
            if batch[0].is_none() {
                return;
            }
            for child in batch.into_iter().flatten().flatten() {
                f(&child);
                // The one held before is dropped here, with no lock held: it may be a job's
                // last reference.
                from = Some(child);
            }
        }
    }

    /// The next children for a walk (see "Killing" in the module docs): up to [`BATCH`] entries
    /// listed after `from` (a child of this job the caller holds, so still listed; `None`: from
    /// the first), stopping at the first listed at or after key `below`; each child, or `None`
    /// if it is dying, which is unlisted here. Looks at no more than [`BATCH`] entries.
    fn next_children(&self, from: Option<&Arc<Job>>, below: u64) -> ChildBatch {
        let mut lists = self.lists.lock();
        let mut at = match from {
            Some(child) => {
                debug_assert!(child.parent.as_deref().is_some_and(|p| ptr::eq(p, self)));
                let entry = child.entry.load(Ordering::Relaxed);
                // SAFETY: `child` is alive, so its `Drop` has not unlisted and freed its entry,
                // and no walk unlists a child it can upgrade: the entry is in this list, which
                // is ours under the lock.
                unsafe { (*entry).next }
            }
            None => lists.children.first,
        };
        let mut batch = [const { None }; BATCH];
        for slot in &mut batch {
            if at.is_null() {
                break;
            }
            #[cfg(feature = "ktest")]
            crate::sched::budget::step();
            // SAFETY: an entry in this list, under its lock: valid until unlisted.
            let entry = unsafe { &*at };
            if entry.key >= below {
                break;
            }
            let next = entry.next;
            let child = entry.job.upgrade();
            if child.is_none() {
                // Dying: its `Drop` waits for this lock, then finds it unlisted.
                // SAFETY: `at` is in this list.
                unsafe { lists.children.unlink(at) };
            }
            *slot = Some(child);
            at = next;
        }
        batch
    }

    /// Calls `f` with the pid and the entry of each live process in this job (not its
    /// children), holding no lock (see the module docs).
    fn for_each_own_entry(&self, f: &mut impl FnMut(u64, &Weak<Process>)) {
        let mut after = 0;
        loop {
            let batch = next_batch(
                &self.lists.lock().processes,
                |&(pid, _)| pid,
                after,
                |(_, process)| process.clone(),
            );
            if batch[0].is_none() {
                return;
            }
            for (pid, process) in batch.iter().flatten() {
                after = *pid;
                f(*pid, process);
            }
        }
    }

    /// Calls `f` with the pid and the entry of each live process in this job's subtree, holding
    /// no lock (see the module docs).
    fn for_each_entry(self: &Arc<Self>, mut f: impl FnMut(u64, &Weak<Process>)) {
        self.for_each_job(&mut |job| job.for_each_own_entry(&mut f));
    }

    /// Calls `f` with the pid of each live process in this job's subtree, holding no lock.
    pub fn for_each_pid(self: &Arc<Self>, mut f: impl FnMut(u64)) {
        self.for_each_entry(|pid, _| f(pid));
    }

    /// The live process `pid`, if it is in this job's subtree.
    pub fn find_process(self: &Arc<Self>, pid: u64) -> Option<Arc<Process>> {
        let mut found = None;
        self.for_each_entry(|p, process| {
            if p == pid && found.is_none() {
                found = process.upgrade();
            }
        });
        found
    }

    /// Marks this job and every job below it killed, for good, and kills every process in
    /// them (see [`Process::kill`]). Each job is marked before its processes and children are
    /// walked, so no process escapes and none starts in the subtree afterwards (see the module
    /// docs). The caller is raised to the kernel level (`sched::raise_ceiling`) for the whole
    /// walk, from before the first job is marked to after the last process is killed (invariant
    /// S11): the threads of the processes and jobs still ahead of it, at user levels, cannot
    /// keep it from them; each process's own kill takes no raise of its own then (a raise does
    /// not nest). Thread context, with interrupts on and no spinning lock held (asserted).
    pub fn kill(self: &Arc<Self>) {
        assert!(
            crate::arch::interrupts::are_enabled(),
            "job: a kill with interrupts off"
        );
        // Put back as this returns, with no lock held (see `sched::raise_ceiling`).
        let _ceiling = crate::sched::raise_ceiling();
        self.for_each_job(&mut |job| {
            {
                let _lists = job.lists.lock();
                // Under the list's lock, which is what pairs it with a spawn's check (see
                // "Killing" in the module docs). SeqCst: see `charge_live`.
                job.killed.store(true, Ordering::SeqCst);
            }
            // Dead from the kill on (the flag is set): its reserve comes back now, whatever
            // still holds it.
            job.retire();
            job.for_each_own_entry(&mut |_, process| {
                if let Some(process) = process.upgrade() {
                    process.kill();
                    #[cfg(feature = "ktest")]
                    pause_in_walk();
                }
            });
        });
    }

    /// Lets go of one holder (see "Death" in the module docs): the job dies with its last.
    fn let_go(&self) {
        // AcqRel: as for a reference count.
        if self.holders.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.retire();
        }
    }

    /// The job's death, once (later calls do nothing): its reserves come back to its parent,
    /// which from then on counts only its claim (see [`Job::held`]), and it stops holding its
    /// parent, which may die of it in turn. Pages and charges it still has keep their claim
    /// until they go. Takes [`ACCOUNTS`] once a level, nothing else, and allocates and frees
    /// nothing, so it runs under any lock; at most [`JOB_DEPTH_MAX`] levels.
    fn retire(&self) {
        let mut job = self;
        while let Some(parent) = job.parent.as_deref() {
            {
                let _accounts = ACCOUNTS.lock();
                // Relaxed: set and read under `ACCOUNTS`.
                if job.retired.load(Ordering::Relaxed) {
                    return;
                }
                // What the parent's claim drops by: the larger-of falls to the claim.
                let falls = [ChargeKind::KernelBytes, ChargeKind::Frames].map(|kind| {
                    let k = kind as usize;
                    let claimed = job.claimed[k].load(Ordering::Relaxed);
                    (kind, job.held(k, claimed) - claimed)
                });
                job.retired.store(true, Ordering::Relaxed);
                for (kind, fall) in falls {
                    if fall > 0 {
                        parent.lower_claimed_locked(kind, fall);
                    }
                }
            }
            // AcqRel: as in `let_go`.
            if parent.holders.fetch_sub(1, Ordering::AcqRel) != 1 {
                return;
            }
            job = parent;
        }
    }

    /// Charges `amount` of `kind` to this job: its claim and every claim the walk reaches
    /// ([`raise_claimed`](Job::raise_claimed)), then its usage and every ancestor's. Nothing
    /// changes if the claim is refused (`NoMemory`).
    fn raise(&self, kind: ChargeKind, amount: u64) -> Result<(), Error> {
        self.raise_claimed(kind, amount, false)?;
        self.raise_usage(kind, amount);
        Ok(())
    }

    /// Charges the heap's `amount` of kernel bytes to this job, a scope's headroom
    /// (`mm::heap::charging`): `NoMemory` and no change if it does not fit, as [`Job::charge`].
    pub(crate) fn heap_reserve(&self, amount: u64) -> Result<(), Error> {
        self.raise(ChargeKind::KernelBytes, amount)
    }

    /// Charges `amount` of kernel bytes whether it fits or not: pages a scope took beyond its
    /// headroom (a kernel bug, counted by `mm::heap::overruns`; the scope then fails).
    pub(crate) fn heap_force(&self, amount: u64) {
        let forced = self.raise_claimed(ChargeKind::KernelBytes, amount, true);
        debug_assert!(forced.is_ok());
        self.raise_usage(ChargeKind::KernelBytes, amount);
    }

    /// Releases `amount` of kernel bytes: heap pages that left this job, or headroom a scope
    /// did not use.
    pub(crate) fn heap_release(&self, amount: u64) {
        self.lower(ChargeKind::KernelBytes, amount);
    }

    /// Raises the usage of this job and every ancestor by `amount` of `kind`, after the claims.
    fn raise_usage(&self, kind: ChargeKind, amount: u64) {
        let k = kind as usize;
        let mut level = Some(self);
        while let Some(job) = level {
            // AcqRel: `charge_live`'s check must not move above the charge (see there). It
            // cannot overflow: the usage is at most the claim, which the walk kept within the
            // cap.
            job.usage[k].fetch_add(amount, Ordering::AcqRel);
            level = job.parent.as_deref();
        }
    }

    /// Releases `amount` of `kind` from this job: its usage and every ancestor's, then the
    /// claims ([`lower_claimed`](Job::lower_claimed)), in the reverse order of
    /// [`raise`](Job::raise).
    fn lower(&self, kind: ChargeKind, amount: u64) {
        let k = kind as usize;
        let mut level = Some(self);
        while let Some(job) = level {
            let before = job.usage[k].fetch_sub(amount, Ordering::AcqRel);
            debug_assert!(before >= amount, "job: {kind:?} released more than charged");
            level = job.parent.as_deref();
        }
        self.lower_claimed(kind, amount);
    }

    /// The larger of a job's claim of `kind` (at index `k`) and its reserve, or once it is
    /// dead its claim alone: what it claims of its parent. Under [`ACCOUNTS`], which orders
    /// the read of `retired`.
    fn held(&self, k: usize, claimed: u64) -> u64 {
        if self.retired.load(Ordering::Relaxed) {
            claimed
        } else {
            claimed.max(self.reserve[k])
        }
    }

    /// Raises this job's claim of `kind` by `amount`, and each ancestor's by what the level
    /// below passes up (the rise of its larger-of claim and reserve), up to the first level
    /// that passes nothing; or changes nothing, `NoMemory`, if a level reached would pass its
    /// cap. Under [`ACCOUNTS`]: a check pass, then the same walk applying it. At most
    /// [`JOB_DEPTH_MAX`] + 1 levels each.
    /// With `force` the claims are raised even past their caps (the check pass is skipped).
    fn raise_claimed(&self, kind: ChargeKind, amount: u64, force: bool) -> Result<(), Error> {
        if amount == 0 {
            return Ok(());
        }
        let k = kind as usize;
        let _accounts = ACCOUNTS.lock();
        // Relaxed throughout: every claim is read and written under `ACCOUNTS`, which orders
        // them (only `Drop`'s check reads one without it, when no writer is left).
        let walk = |apply: bool| {
            let mut job = self;
            let mut rise = amount;
            loop {
                let claimed = job.claimed[k].load(Ordering::Relaxed);
                let new = claimed
                    .checked_add(rise)
                    .filter(|&n| force || n <= job.limits[k])
                    .ok_or(Error::NoMemory)?;
                if apply {
                    job.claimed[k].store(new, Ordering::Relaxed);
                }
                let Some(parent) = job.parent.as_deref() else {
                    return Ok(());
                };
                rise = job.held(k, new) - job.held(k, claimed);
                if rise == 0 {
                    return Ok(());
                }
                job = parent;
            }
        };
        if !force {
            walk(false)?;
        }
        walk(true)
    }

    /// Lowers this job's claim of `kind` by `amount`, and each ancestor's by what the level
    /// below gives back (the fall of its larger-of claim and reserve), down to the first level
    /// that gives back nothing. Under [`ACCOUNTS`]; at most [`JOB_DEPTH_MAX`] + 1 levels.
    fn lower_claimed(&self, kind: ChargeKind, amount: u64) {
        if amount == 0 {
            return;
        }
        let _accounts = ACCOUNTS.lock();
        self.lower_claimed_locked(kind, amount);
    }

    /// [`lower_claimed`](Job::lower_claimed), with [`ACCOUNTS`] held by the caller.
    fn lower_claimed_locked(&self, kind: ChargeKind, amount: u64) {
        let k = kind as usize;
        let mut job = self;
        let mut fall = amount;
        loop {
            // Relaxed: as in `raise_claimed`.
            let claimed = job.claimed[k].load(Ordering::Relaxed);
            debug_assert!(claimed >= fall, "job: {kind:?} claim released below zero");
            let new = claimed.saturating_sub(fall);
            job.claimed[k].store(new, Ordering::Relaxed);
            let Some(parent) = job.parent.as_deref() else {
                return;
            };
            fall = job.held(k, claimed) - job.held(k, new);
            if fall == 0 {
                return;
            }
            job = parent;
        }
    }
}

/// Up to [`BATCH`] entries of `list` with the smallest keys above `after`, by increasing key:
/// each entry's key and what `take` makes of it. Keys are unique within `list`.
fn next_batch<T, U>(
    list: &LinkedList<T>,
    key: impl Fn(&T) -> u64,
    after: u64,
    take: impl Fn(&T) -> U,
) -> [Option<(u64, U)>; BATCH] {
    let mut picked: [Option<(u64, &T)>; BATCH] = [None; BATCH];
    for item in list {
        #[cfg(feature = "ktest")]
        crate::sched::budget::step();
        let k = key(item);
        if k <= after || picked[BATCH - 1].is_some_and(|(last, _)| last < k) {
            continue;
        }
        // Insert in order; the entry with the largest key falls off the end.
        let at = picked
            .iter()
            .position(|p| p.is_none_or(|(other, _)| k < other))
            .expect("there is room before the last entry");
        picked[at..].rotate_right(1);
        picked[at] = Some((k, item));
    }
    picked.map(|p| p.map(|(k, item)| (k, take(item))))
}

/// Removes the first element of `list` that `pick` selects, if any, without allocating.
/// Whether one was removed.
pub fn remove_first<T>(list: &mut LinkedList<T>, pick: impl FnMut(&T) -> bool) -> bool {
    let Some(i) = list.iter().position(pick) else {
        return false;
    };
    let mut tail = list.split_off(i);
    tail.pop_front();
    list.append(&mut tail);
    true
}

impl Drop for Job {
    /// Leaves the parent's list of children, and dies if it has not yet (a job that never had a
    /// holder). Every process and every child holds its job, and every charge its job, so
    /// nothing is left in the lists or charged.
    fn drop(&mut self) {
        let lists = self.lists.get_mut();
        debug_assert!(lists.processes.is_empty());
        debug_assert!(lists.children.first.is_null());
        debug_assert_eq!(
            self.usage(),
            JobLimits::default(),
            "job: dropped while charged"
        );
        debug_assert!(
            self.claimed.iter().all(|c| c.load(Ordering::Relaxed) == 0),
            "job: dropped while claimed"
        );
        debug_assert_eq!(heap::held(self), 0, "job: dropped holding heap pages");
        let entry = *self.entry.get_mut();
        if let Some(parent) = &self.parent
            && !entry.is_null()
        {
            {
                let mut lists = parent.lists.lock();
                // SAFETY: its own entry, freed only below; listed unless a walk unlisted it
                // (it found the job dying), under this lock.
                if unsafe { (*entry).listed } {
                    // SAFETY: as above: in the parent's list.
                    unsafe { lists.children.unlink(entry) };
                }
            }
            // SAFETY: made by `Box::into_raw` in `new_child`; out of every list, so no one
            // else reaches it.
            drop(unsafe { Box::from_raw(entry) });
        }
        // With nothing charged inside it, the job claims at most its reserves of its parent:
        // given back here unless it died before.
        self.retire();
    }
}

/// An amount of one resource charged to a job (and its ancestors); released when dropped.
/// It lives in the object it pays for.
#[must_use = "dropping a charge releases it"]
pub struct Charge {
    job: Arc<Job>,
    kind: ChargeKind,
    amount: u64,
}

impl Charge {
    /// The job this charge is to.
    pub fn job(&self) -> &Arc<Job> {
        &self.job
    }

    /// Charges `more` on top, like [`Job::charge`]: `NoMemory` (and no change) if it does not
    /// fit.
    pub fn grow(&mut self, more: u64) -> Result<(), Error> {
        self.job.raise(self.kind, more)?;
        self.amount += more;
        Ok(())
    }

    /// Releases `less` of the amount held (at most all of it).
    pub fn shrink(&mut self, less: u64) {
        assert!(less <= self.amount, "job: shrinking a charge below zero");
        self.job.lower(self.kind, less);
        self.amount -= less;
    }

    /// Takes over `other`, a charge of the same kind to the same job: this charge then holds
    /// both amounts, and releases them together. No usage changes on the way (what `other`
    /// charged stays charged), and it takes constant time and no lock, so an object that
    /// charges piece by piece can merge a fresh charge into the one it holds under its own
    /// spinning lock (a fill-on-touch memory object's `fill_page`). Panics if `other` is to
    /// another job or of another kind.
    pub fn absorb(&mut self, other: Charge) {
        assert!(
            Arc::ptr_eq(&self.job, &other.job) && self.kind == other.kind,
            "job: absorbing a charge to another job, or of another kind"
        );
        self.amount += other.amount;
        // Not `Charge::drop`, which would release the amount: only its reference to the job
        // goes (never the last one: this charge holds the same job).
        let other = core::mem::ManuallyDrop::new(other);
        // SAFETY: `other` is never dropped or used again (`ManuallyDrop`, shadowed), so its
        // `Arc` is read out, and so dropped, exactly once; its other fields are plain values.
        drop(unsafe { core::ptr::read(&other.job) });
    }

    /// Splits `amount` (at most all of it) off into a charge of its own, to the same job and
    /// of the same kind: the reverse of [`absorb`](Self::absorb). No usage changes (the
    /// amount is released when the charge returned is dropped), and it takes constant time
    /// and no lock (one more reference to the job), so an object can take a part of its
    /// charge out under its own spinning lock and release it once it has let go (a
    /// fill-on-touch memory object's `give_back`: `lower` takes the accounts lock).
    pub fn split(&mut self, amount: u64) -> Charge {
        assert!(
            amount <= self.amount,
            "job: splitting more off a charge than it holds"
        );
        self.amount -= amount;
        Charge {
            job: self.job.clone(),
            kind: self.kind,
            amount,
        }
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.job.lower(self.kind, self.amount);
    }
}

/// A holder of a job (see "Death" in the module docs): what [`Job::new_child`] returns and a
/// job handle holds (`Object::Job`). The job dies when its last holder goes. Use it as the
/// job's `Arc`.
#[derive(Debug)]
pub struct LiveJob(Arc<Job>);

impl LiveJob {
    /// A holder of `job`. A holder of a dead job does not bring it back (its reserve is gone
    /// for good); only the root (which never dies) and kernel tests make one of a job they
    /// already hold.
    pub fn new(job: Arc<Job>) -> LiveJob {
        // Relaxed: as for a reference count.
        job.holders.fetch_add(1, Ordering::Relaxed);
        LiveJob(job)
    }
}

impl Clone for LiveJob {
    fn clone(&self) -> LiveJob {
        LiveJob::new(self.0.clone())
    }
}

impl Deref for LiveJob {
    type Target = Arc<Job>;

    fn deref(&self) -> &Arc<Job> {
        &self.0
    }
}

impl Drop for LiveJob {
    fn drop(&mut self) {
        self.0.let_go();
    }
}

/// How long a job-wide walk sleeps, once, right after its first step (ktest builds; 0: not at
/// all): a kill after the first process it kills, a suspend token's walk after the first job it
/// steps. To hold that gap open for `job_kill_outruns_higher_levels` and
/// `job_suspend_outruns_higher_levels`: a walk that ran at its caller's own level there would
/// never run again once higher-level threads of the jobs and processes still ahead of it spin
/// on every core.
#[cfg(feature = "ktest")]
pub static WALK_PAUSE_NS: AtomicU64 = AtomicU64::new(0);

/// Sleeps for [`WALK_PAUSE_NS`], once, if it is set (ktest builds).
#[cfg(feature = "ktest")]
fn pause_in_walk() {
    let pause = WALK_PAUSE_NS.swap(0, Ordering::SeqCst);
    if pause > 0 {
        crate::sched::sleep(pause);
    }
}

/// The cores the last suspend token's walk sent a reschedule IPI (ktest builds): a bit per
/// core, as `sched::interrupt_cores` takes them.
#[cfg(feature = "ktest")]
pub static LAST_TOKEN_CORES: AtomicU64 = AtomicU64::new(0);

/// The headroom of a suspend token: the token in its `Arc`.
pub const SUSPEND_TOKEN_HEADROOM: u64 = heap::arc_headroom::<SuspendToken>();

/// A suspend token (`job_suspend`, spec §12.7): while it lives, no thread of a process in its
/// job's subtree runs user code (see "Suspending" in the module docs). Handles to it share it
/// (a duplicate is the same token); its `Drop`, when the last goes, resumes the job unless
/// another token holds it.
#[derive(Debug)]
pub struct SuspendToken {
    job: Arc<Job>,
    /// Set once its walk has raised the counts: a token dropped before (its charging scope
    /// failed) has nothing to lower.
    applied: bool,
}

impl SuspendToken {
    /// Suspends `job`'s subtree: a token allocated for `charged` (the caller's job:
    /// [`SUSPEND_TOKEN_HEADROOM`], `NoMemory` if it has no room, and then nothing is
    /// suspended), then the walk that raises every count in the subtree and sends the threads
    /// running on other cores a reschedule IPI ([`Job::suspend_walk`]). The caller runs the
    /// walk and the IPIs raised to the kernel level (`sched::raise_ceiling`, invariant S11):
    /// the threads of the jobs it has not stepped yet, at user levels, cannot keep it from
    /// them. `Invalid` if `job` or an ancestor has been killed (one killed later ends anyway: a
    /// kill wins). Thread context, with interrupts on and no lock held.
    pub fn new(job: &Arc<Job>, charged: &Arc<Job>) -> Result<Arc<SuspendToken>, Error> {
        if job.is_killed() {
            return Err(Error::Invalid);
        }
        let mut token = heap::charging(charged, SUSPEND_TOKEN_HEADROOM, || {
            Arc::new(SuspendToken {
                job: job.clone(),
                applied: false,
            })
        })?;
        // Before the walk: no one else holds the token yet, and from here on its drop lowers
        // what the walk raises (the walk cannot fail).
        Arc::get_mut(&mut token)
            .expect("a new token has one holder")
            .applied = true;
        assert!(
            crate::arch::interrupts::are_enabled(),
            "job: a suspend with interrupts off"
        );
        // Put back once the IPIs are sent, with no lock held (see `sched::raise_ceiling`).
        let ceiling = crate::sched::raise_ceiling();
        let mut cores = 0;
        job.suspend_walk(true, &mut cores);
        #[cfg(feature = "ktest")]
        LAST_TOKEN_CORES.store(cores, Ordering::SeqCst);
        crate::sched::interrupt_cores(cores);
        drop(ceiling);
        Ok(token)
    }
}

impl Drop for SuspendToken {
    /// Resumes its job's subtree, unless other tokens hold it: lowers every count, and wakes
    /// the stopped threads of each job whose count reaches 0 ([`Job::suspend_walk`]), raised
    /// to the kernel level for the whole walk as [`SuspendToken::new`] is (resumed threads at
    /// user levels cannot keep it from the jobs still ahead). Runs with interrupts on, never
    /// under a spinning lock (asserted; see "Suspending" in the module docs): the walk takes
    /// each job's lists lock in turn.
    fn drop(&mut self) {
        if self.applied {
            assert!(
                crate::arch::interrupts::are_enabled(),
                "job: a suspend token dropped with interrupts off"
            );
            // Put back as the walk ends, with no lock held (see `sched::raise_ceiling`).
            let _ceiling = crate::sched::raise_ceiling();
            self.job.suspend_walk(false, &mut 0);
        }
    }
}

impl Job {
    /// Whether a suspend token holds this job (its own or an ancestor's): its threads run no
    /// user code. One load; takes no lock.
    pub fn is_suspended(&self) -> bool {
        // SeqCst: pairs with the walks' changes and with the waiters' checks (W1: the count
        // is lowered before the list is woken, and a waiter links before it checks).
        self.suspended.load(Ordering::SeqCst) > 0
    }

    /// How many suspend tokens hold this job (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn suspend_count(&self) -> u32 {
        self.suspended.load(Ordering::SeqCst)
    }

    /// One suspend walk up (`up`, and its IPIs) or down this job's subtree, as a token makes
    /// and closes, with no token (ktest builds): to measure the walks apart from the token's
    /// allocation. Pair each walk up with one down.
    #[cfg(feature = "ktest")]
    pub fn suspend_walk_alone(self: &Arc<Self>, up: bool) {
        let mut cores = 0;
        self.suspend_walk(up, &mut cores);
        crate::sched::interrupt_cores(cores);
    }

    /// Where the stopped threads of this job's processes wait (`sched::stop_if_suspended`),
    /// woken when its count drops to 0.
    pub fn resumed(&self) -> &WaiterList {
        &self.resumed
    }

    /// One suspend token's step down this job's subtree (see "Suspending" in the module
    /// docs): `up` raises each job's count by one and adds to `cores` the cores whose running
    /// thread belongs to it (`sched::cores_running`, looked at after the raise), else lowers
    /// it by one and wakes the `resumed` list of each job it brings to 0. Each job is stepped
    /// under its lists lock, and only the children listed before that step are visited (one
    /// listed later took the stepped count when it was listed). One lists lock at a time, a
    /// batch of children per hold ([`Job::for_each_child`]), with no lock held while looking
    /// at the cores, waking or dropping what a batch upgraded. Recurses at most
    /// [`JOB_DEPTH_MAX`] levels. Thread context.
    fn suspend_walk(self: &Arc<Self>, up: bool, cores: &mut u64) {
        let (point, resumed) = {
            let lists = self.lists.lock();
            // The step: one step under the lock (`budget`).
            #[cfg(feature = "ktest")]
            crate::sched::budget::step();
            // SeqCst: see `is_suspended`, and `sched::cores_running`. Bounded: every token
            // alive is a heap object, far fewer than 2^32, and a count holds at most one step
            // of each.
            let before = if up {
                self.suspended.fetch_add(1, Ordering::SeqCst)
            } else {
                self.suspended.fetch_sub(1, Ordering::SeqCst)
            };
            debug_assert!(up || before > 0, "job: a suspend count below zero");
            (lists.added, !up && before == 1)
        };
        if resumed {
            self.resumed.wake_all();
        }
        if up {
            *cores |= crate::sched::cores_running(self);
        }
        #[cfg(feature = "ktest")]
        pause_in_walk();
        // Children listed at or after `point` were listed after this job's step.
        self.for_each_child(point, &mut |child| child.suspend_walk(up, cores));
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;

    use sumi_abi::{Error, JobLimits};

    use super::*;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::ExitStatus;
    use crate::user::identity::Identity;
    use crate::user::process::{self, Process, SpawnError, spawn_with_log};
    use crate::user::{TEST_EXIT_ZERO_ELF, TEST_SPIN_ELF};

    const UNLIMITED: JobLimits = JobLimits::UNLIMITED;
    const ZERO: JobLimits = JobLimits {
        kernel_bytes: 0,
        frames: 0,
        processes: 0,
        threads: 0,
        max_priority: 0,
        reserve_kernel_bytes: 0,
        reserve_frames: 0,
    };

    fn child(parent: &Arc<Job>, limits: JobLimits) -> crate::object::job::LiveJob {
        Job::new_child(parent, limits, false).expect("room for a job")
    }

    ktest!(absorb_merges_charges, {
        // `Charge::absorb`: one charge then holds both amounts; no usage changes on the way,
        // and all of it is released together.
        let job = child(&Job::root(), UNLIMITED);
        let mut held = Job::charge(&job, ChargeKind::Frames, 3).expect("room");
        let fresh = Job::charge(&job, ChargeKind::Frames, 1).expect("room");
        assert_eq!(job.usage().frames, 4);
        held.absorb(fresh);
        assert_eq!(job.usage().frames, 4);
        held.shrink(1);
        assert_eq!(job.usage().frames, 3);
        drop(held);
        assert_eq!(job.usage(), JobLimits::default());
        // The job is held as before: one reference went with the absorbed charge.
        let before = Arc::strong_count(&job);
        let mut held = Job::charge(&job, ChargeKind::Frames, 1).expect("room");
        held.absorb(Job::charge(&job, ChargeKind::Frames, 1).expect("room"));
        assert_eq!(Arc::strong_count(&job), before + 1);
        drop(held);
        assert_eq!(Arc::strong_count(&job), before);
        assert_eq!(job.usage(), JobLimits::default());
    });

    fn spawn_exit_zero(job: &Arc<Job>) -> Result<(u64, Arc<Process>), SpawnError> {
        spawn_with_log(job, TEST_EXIT_ZERO_ELF, "exit_zero")
    }

    ktest!(charges_reach_ancestors, {
        let a = child(&Job::root(), UNLIMITED);
        let b = child(
            &a,
            JobLimits {
                frames: 5,
                ..UNLIMITED
            },
        );
        let c = child(&b, UNLIMITED);
        let jobs = [&a, &b, &c];
        let before = jobs.map(|j| j.usage());
        let charges = [
            Job::charge(&c, ChargeKind::KernelBytes, 100).unwrap(),
            Job::charge(&c, ChargeKind::Frames, 3).unwrap(),
            Job::charge(&c, ChargeKind::Processes, 1).unwrap(),
            Job::charge(&c, ChargeKind::Threads, 2).unwrap(),
        ];
        for (job, before) in jobs.iter().zip(before) {
            let u = job.usage();
            assert_eq!(
                (u.kernel_bytes, u.frames, u.processes, u.threads),
                (
                    before.kernel_bytes + 100,
                    before.frames + 3,
                    before.processes + 1,
                    before.threads + 2
                )
            );
        }
        // `b` allows 5 frames: 2 more fit, a third does not, and a failed charge changes
        // nothing anywhere.
        let during = jobs.map(|j| j.usage());
        assert_eq!(
            Job::charge(&c, ChargeKind::Frames, 3).err(),
            Some(Error::NoMemory)
        );
        assert_eq!(jobs.map(|j| j.usage()), during);
        let two = Job::charge(&c, ChargeKind::Frames, 2).unwrap();
        assert_eq!(
            Job::charge(&c, ChargeKind::Frames, 1).err(),
            Some(Error::NoMemory)
        );
        drop(two);
        drop(charges);
        assert_eq!(jobs.map(|j| j.usage()), before);
        assert_eq!(c.usage(), ZERO);
    });

    ktest!(priority_ceiling_is_the_lowest_of_the_chain, {
        let ceiling = |max_priority| JobLimits {
            max_priority,
            ..UNLIMITED
        };
        assert_eq!(Job::root().effective_max_priority(), 31);
        assert_eq!(Job::root().limits().max_priority, 31);
        let open = child(&Job::root(), UNLIMITED);
        assert_eq!(open.effective_max_priority(), 31, "u64::MAX: the parent's");
        let twenty = child(&open, ceiling(20));
        assert_eq!(twenty.effective_max_priority(), 20);
        // A child cannot raise its ceiling above an ancestor's, only lower it.
        assert_eq!(child(&twenty, ceiling(25)).effective_max_priority(), 20);
        assert_eq!(child(&twenty, ceiling(10)).effective_max_priority(), 10);
        assert_eq!(child(&twenty, UNLIMITED).effective_max_priority(), 20);
        // Values above PRIORITY_MAX are capped by the root's.
        assert_eq!(child(&open, ceiling(1000)).effective_max_priority(), 31);
        assert_eq!(child(&open, ceiling(0)).effective_max_priority(), 0);
        // A ceiling is not a usage.
        assert_eq!(twenty.usage().max_priority, 0);
    });

    ktest!(limit_fails_cleanly, {
        let job = child(
            &Job::root(),
            JobLimits {
                frames: 8,
                ..UNLIMITED
            },
        );
        let frames = pmm::free_frames();
        assert_eq!(spawn_exit_zero(&job).err(), Some(SpawnError::OutOfMemory));
        assert_eq!(job.usage(), ZERO);
        assert!(job.pids().is_empty());
        assert_eq!(pmm::free_frames(), frames);
    });

    ktest!(sibling_unaffected, {
        let parent = child(
            &Job::root(),
            JobLimits {
                frames: 1000,
                ..UNLIMITED
            },
        );
        let a = child(
            &parent,
            JobLimits {
                frames: 500,
                ..UNLIMITED
            },
        );
        let b = child(&parent, UNLIMITED);
        let full = Job::charge(&a, ChargeKind::Frames, 500).unwrap();
        assert_eq!(
            Job::charge(&a, ChargeKind::Frames, 1).err(),
            Some(Error::NoMemory)
        );
        assert_eq!(spawn_exit_zero(&a).err(), Some(SpawnError::OutOfMemory));
        let (_, process) = spawn_exit_zero(&b).expect("the sibling still has room");
        assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
        drop(full);
        assert_eq!(a.usage(), ZERO);
    });

    ktest!(spawn_then_exit_restores_usage, {
        let root = Job::root();
        let job = child(&root, UNLIMITED);
        let (before, root_before) = (job.usage(), root.usage());
        let prepared = process::prepare(
            &job,
            TEST_EXIT_ZERO_ELF,
            "exit_zero",
            Identity::ROOT,
            1,
            b"debug_log\0",
            0,
        )
        .expect("exit_zero loads");
        // Before it starts, what it has so far is charged.
        let ready = job.usage();
        assert_eq!(ready.processes, 1);
        // Its kernel stack (16 frames), its image and its page tables, and its handle table.
        // Its main stack is charged a page at a time, when it first touches each (invariant
        // M10): none yet.
        let kstack = crate::mm::kstack::STACK_SIZE / 4096;
        assert!(
            ready.frames > kstack && ready.frames < kstack + 16,
            "{ready:?}"
        );
        assert!(ready.kernel_bytes > 0, "{ready:?}");
        let (_, process) = prepared.start([(Object::DebugLog, DEBUG_LOG_RIGHTS)]);
        assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
        // Once it has ended, only the process object is left, until it is dropped.
        assert_eq!(job.usage().processes, 0);
        assert_eq!(job.usage().frames, 0);
        drop(process);
        assert_eq!(job.usage(), before);
        assert_eq!(root.usage(), root_before);
    });

    ktest!(handle_info_tells_job_and_app_ids, {
        // `handle_info` (invariant H9): a job handle's id is the job's id, which for a job that
        // started an app is that app's id, the one stamped on its processes' messages; a job
        // inside another's app has its own id, not the app's. A process handle's id is its pid.
        let app = Job::new_child(&Job::root(), UNLIMITED, true).expect("room for a job");
        let inner = Job::new_child(&app, UNLIMITED, false).expect("room for a job");
        let (kind, id, peer) = Object::Job(app.clone()).describe();
        assert_eq!((kind, peer), (sumi_abi::HANDLE_KIND_JOB, 0));
        assert_eq!((id, app.app()), (app.id(), app.id()));
        let (_, inner_id, _) = Object::Job(inner.clone()).describe();
        assert_eq!((inner_id, inner.app()), (inner.id(), app.id()));
        assert_ne!(inner_id, id);
        let prepared = process::prepare(
            &app,
            TEST_EXIT_ZERO_ELF,
            "exit_zero",
            Identity::ROOT,
            1,
            b"debug_log\0",
            0,
        )
        .expect("exit_zero loads");
        let (_, process) = prepared.start([(Object::DebugLog, DEBUG_LOG_RIGHTS)]);
        assert_eq!(
            process.job.app(),
            id,
            "the app its messages are stamped with"
        );
        assert_eq!(
            Object::Process(process.clone()).describe(),
            (sumi_abi::HANDLE_KIND_PROCESS, process.pid, 0)
        );
        assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
        drop((process, inner, app));
    });

    ktest!(job_kill_ends_subtree, {
        let job = child(&Job::root(), UNLIMITED);
        let below = child(&job, UNLIMITED);
        let spinners: Vec<Arc<Process>> = (0..3)
            .map(|_| {
                let spin = process::spawn(
                    &below,
                    TEST_SPIN_ELF,
                    "spin",
                    Identity::ROOT,
                    alloc::vec![],
                    b"",
                );
                spin.expect("spin loads").1
            })
            .collect();
        let mut listed = Vec::new();
        job.for_each_pid(|pid| listed.push(pid));
        listed.sort_unstable();
        let mut pids: Vec<u64> = spinners.iter().map(|p| p.pid).collect();
        pids.sort_unstable();
        assert_eq!(listed, pids, "the subtree's processes");
        assert!(job.pids().is_empty(), "all three are in the child job");
        job.kill();
        for spinner in &spinners {
            assert_eq!(
                spinner.wait_exit(),
                ExitStatus::Killed {
                    vector: sumi_abi::KILL_BY_MANAGE
                }
            );
        }
        let mut left = 0;
        job.for_each_pid(|_| left += 1);
        assert_eq!(left, 0);
        drop(spinners);
        assert_eq!(job.usage().processes, 0);
        drop(below);
        // A job goes once its last page lets go of it (the deferred releases, settled here).
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), ZERO);
    });

    fn spawn_in(job: &Arc<Job>, elf: &[u8]) -> Result<(u64, Arc<Process>), SpawnError> {
        process::spawn(job, elf, "x", Identity::ROOT, alloc::vec![], b"")
    }

    ktest!(job_kill_blocks_new_spawns, {
        let job = child(&Job::root(), UNLIMITED);
        let below = child(&job, UNLIMITED);
        let (before, below_before) = (job.usage(), below.usage());
        assert!(!job.is_killed());
        job.kill();
        assert!(job.is_killed() && below.is_killed());
        // Into the job, and into a job below it: Invalid, and nothing stays charged.
        assert_eq!(
            spawn_in(&job, TEST_EXIT_ZERO_ELF).err(),
            Some(SpawnError::Invalid)
        );
        assert_eq!(
            spawn_in(&below, TEST_EXIT_ZERO_ELF).err(),
            Some(SpawnError::Invalid)
        );
        assert_eq!(
            Job::new_child(&job, UNLIMITED, false).err(),
            Some(Error::Invalid)
        );
        assert_eq!(
            Job::new_child(&below, UNLIMITED, false).err(),
            Some(Error::Invalid)
        );
        assert_eq!((job.usage(), below.usage()), (before, below_before));
        assert_eq!(below.usage(), ZERO);
        assert!(job.pids().is_empty() && below.pids().is_empty());
        // Its siblings are not affected.
        let sibling = child(&Job::root(), UNLIMITED);
        let (_, process) = spawn_in(&sibling, TEST_EXIT_ZERO_ELF).expect("a live job");
        assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
    });

    ktest!(kill_between_prepare_and_commit, {
        let prepare = |job: &Arc<Job>| {
            process::prepare(job, TEST_EXIT_ZERO_ELF, "x", Identity::ROOT, 0, b"", 0)
                .expect("exit_zero loads")
        };
        // Killed after the process was made, before the commit check: the check fails and
        // the spawn releases everything.
        let job = child(&Job::root(), UNLIMITED);
        let prepared = prepare(&job);
        let pid = prepared.process().pid;
        assert_eq!(job.pids(), [pid]);
        job.kill();
        assert_eq!(prepared.check_job(), Err(SpawnError::Invalid));
        drop(prepared);
        assert_eq!(job.usage(), ZERO);
        // Killed after the commit check, before the start: the walk found it in its job and
        // marked it, so it starts killed and never runs (exit_zero would exit with 0).
        let job = child(&Job::root(), UNLIMITED);
        let prepared = prepare(&job);
        assert_eq!(prepared.check_job(), Ok(()));
        job.kill();
        let (_, process) = prepared.start([]);
        assert_eq!(
            process.wait_exit(),
            ExitStatus::Killed {
                vector: sumi_abi::KILL_BY_MANAGE
            }
        );
        drop(process);
        assert_eq!(job.usage(), ZERO);
    });

    ktest!(find_process_stays_in_the_subtree, {
        let (a, b) = (
            child(&Job::root(), UNLIMITED),
            child(&Job::root(), UNLIMITED),
        );
        let below = child(&a, UNLIMITED);
        let spin = |job| {
            process::spawn(
                job,
                TEST_SPIN_ELF,
                "spin",
                Identity::ROOT,
                alloc::vec![],
                b"",
            )
            .expect("spin loads")
        };
        let (pid, spinner) = spin(&below);
        assert!(
            a.find_process(pid)
                .is_some_and(|p| Arc::ptr_eq(&p, &spinner))
        );
        assert!(Job::root().find_process(pid).is_some());
        assert!(b.find_process(pid).is_none(), "another subtree");
        assert!(a.find_process(u64::MAX).is_none());
        spinner.kill();
        spinner.wait_exit();
        // Ended, it can no longer be found.
        assert!(a.find_process(pid).is_none());
    });

    ktest!(job_depth_is_bounded, {
        let mut chain = alloc::vec![LiveJob::new(Job::root())];
        let mut ended = None;
        for _ in 0..JOB_DEPTH_MAX + 5 {
            match Job::new_child(chain.last().unwrap(), UNLIMITED, false) {
                Ok(job) => chain.push(job),
                Err(e) => {
                    ended = Some(e);
                    break;
                }
            }
        }
        assert_eq!(ended, Some(Error::NoMemory));
        assert_eq!(
            chain.len(),
            JOB_DEPTH_MAX + 1,
            "the root and JOB_DEPTH_MAX levels"
        );
        // Each level but the leaf holds the pages its child's `Arc` and list entry took, and
        // is charged exactly those: the same at every level, as each has one child.
        let per_level = heap::held(&chain[1]);
        assert!(per_level > 0);
        for job in &chain[1..chain.len() - 1] {
            assert_eq!(heap::held(job), per_level);
        }
        assert_eq!(heap::held(chain.last().unwrap()), 0);
        let top = chain[1].clone();
        // Dropping all but the deepest leaves the chain held by it alone; dropping it then
        // frees the whole chain (each level's last page lets go of it through the deferred
        // releases, settled here).
        let leaf = chain.pop().unwrap();
        chain.truncate(1);
        let root = Job::root();
        let (before, held_before) = (root.usage().kernel_bytes, heap::held(&root));
        assert_eq!(
            top.usage().kernel_bytes,
            (JOB_DEPTH_MAX as u64 - 1) * per_level
        );
        drop(top);
        drop(leaf);
        heap::settle_releases();
        let freed_at_root = held_before - heap::held(&root);
        assert_eq!(
            root.usage().kernel_bytes,
            before - (JOB_DEPTH_MAX as u64 - 1) * per_level - freed_at_root
        );
    });

    /// `UNLIMITED` with a cap and a reserve of frames.
    fn frames(cap: u64, reserve: u64) -> JobLimits {
        JobLimits {
            frames: cap,
            reserve_frames: reserve,
            ..UNLIMITED
        }
    }

    ktest!(charge_inside_reserve_never_fails, {
        // P has 100 frames; A reserves 30 of them. B, beside A with no reserve, gets exactly
        // the other 70; A still gets all of its 30, and no more.
        let p = child(&Job::root(), frames(100, 0));
        let a = child(&p, frames(u64::MAX, 30));
        let b = child(&p, UNLIMITED);
        let mut held = Vec::new();
        while let Ok(charge) = Job::charge(&b, ChargeKind::Frames, 1) {
            held.push(charge);
            assert!(held.len() <= 100, "B passed P's cap");
        }
        assert_eq!(held.len(), 70, "B got what A does not reserve");
        for i in 0..30 {
            let charge = Job::charge(&a, ChargeKind::Frames, 1);
            held.push(
                charge.unwrap_or_else(|e| panic!("A's charge {i} inside its reserve: {e:?}")),
            );
        }
        assert_eq!(
            Job::charge(&a, ChargeKind::Frames, 1).err(),
            Some(Error::NoMemory)
        );
        assert_eq!((p.claimed().frames, p.usage().frames), (100, 100));
        drop(held);
        assert_eq!((p.claimed().frames, p.usage().frames), (30, 0));
    });

    ktest!(claimed_passes_only_the_excess, {
        // A reserves 10 below P: P's claim rises by 10 when A is made, by nothing while A
        // charges inside its reserve, and by the excess past it. P's usage is the real use.
        let p = child(&Job::root(), UNLIMITED);
        let start = (p.claimed().frames, p.usage().frames);
        assert_eq!(start, (0, 0));
        let a = child(&p, frames(u64::MAX, 10));
        assert_eq!((p.claimed().frames, p.usage().frames), (10, 0));
        assert_eq!(a.claimed().frames, 0);
        let four = Job::charge(&a, ChargeKind::Frames, 4).unwrap();
        assert_eq!((a.claimed().frames, a.usage().frames), (4, 4));
        assert_eq!((p.claimed().frames, p.usage().frames), (10, 4));
        let ten = Job::charge(&a, ChargeKind::Frames, 10).unwrap();
        assert_eq!((a.claimed().frames, a.usage().frames), (14, 14));
        assert_eq!((p.claimed().frames, p.usage().frames), (14, 14));
        // Releasing walks it back the same way.
        drop(ten);
        assert_eq!((p.claimed().frames, p.usage().frames), (10, 4));
        drop(four);
        assert_eq!((p.claimed().frames, p.usage().frames), (10, 0));
        drop(a);
        // A job goes once its last page lets go of it (the deferred releases, settled here).
        crate::mm::heap::settle_releases();
        assert_eq!((p.claimed().frames, p.usage().frames), start);
    });

    ktest!(reserve_refused_when_it_does_not_fit, {
        // P has 50 frames, 40 of them used: a reserve of 20 does not fit, and the refusal
        // changes nothing at P.
        let p = child(&Job::root(), frames(50, 0));
        let used = Job::charge(&p, ChargeKind::Frames, 40).unwrap();
        let before = (p.claimed(), p.usage());
        assert_eq!(
            Job::new_child(&p, frames(u64::MAX, 20), false).err(),
            Some(Error::NoMemory)
        );
        assert_eq!((p.claimed(), p.usage()), before);
        // Nor does one of kernel bytes past the pools, and that refusal changes nothing
        // either; 10 frames still fit.
        let pool = Job::root().limits().kernel_bytes;
        let kernel = JobLimits {
            reserve_kernel_bytes: pool,
            ..UNLIMITED
        };
        assert_eq!(
            Job::new_child(&p, kernel, false).err(),
            Some(Error::NoMemory)
        );
        assert_eq!((p.claimed(), p.usage()), before);
        let ten = child(&p, frames(u64::MAX, 10));
        assert_eq!(p.claimed().frames, 50);
        drop((ten, used));
    });

    ktest!(reserve_above_its_cap_is_invalid, {
        assert_eq!(
            Job::new_child(&Job::root(), frames(10, 11), false).err(),
            Some(Error::Invalid)
        );
        let kernel = JobLimits {
            kernel_bytes: KERNEL_BYTES_MIN,
            reserve_kernel_bytes: KERNEL_BYTES_MIN + 1,
            ..UNLIMITED
        };
        assert_eq!(
            Job::new_child(&Job::root(), kernel, false).err(),
            Some(Error::Invalid)
        );
        // Equal is fine.
        child(&Job::root(), frames(10, 10));
    });

    ktest!(kernel_cap_below_the_minimum_is_refused, {
        // A job holds whole pages, about one per size class it uses: a kernel-bytes cap below
        // KERNEL_BYTES_MIN is refused (Invalid), and nothing is charged for the attempt.
        let root = Job::root();
        let before = (root.claimed(), root.usage());
        for cap in [0, 4096, KERNEL_BYTES_MIN - 1] {
            let limits = JobLimits {
                kernel_bytes: cap,
                ..UNLIMITED
            };
            assert_eq!(
                Job::new_child(&root, limits, false).err(),
                Some(Error::Invalid),
                "a cap of {cap} bytes"
            );
        }
        assert_eq!((root.claimed(), root.usage()), before);
        let least = child(
            &root,
            JobLimits {
                kernel_bytes: KERNEL_BYTES_MIN,
                ..UNLIMITED
            },
        );
        assert_eq!(least.limits().kernel_bytes, KERNEL_BYTES_MIN);
    });

    ktest!(caps_may_sum_past_the_pool, {
        // Caps are not reservations: two jobs may each be capped at the whole pool.
        let pool = Job::root().limits().frames;
        let a = child(&Job::root(), frames(pool, 0));
        let b = child(&Job::root(), frames(pool, 0));
        assert_eq!((a.limits().frames, b.limits().frames), (pool, pool));
    });

    ktest!(reserve_released_with_the_job, {
        // Review Focus 4: a reserved job whose processes have all exited keeps its reserve
        // claimed at its parent while it is held, until it dies, then gives back exactly that.
        let p = child(&Job::root(), UNLIMITED);
        let start = (p.claimed(), p.usage());
        const KERNEL: u64 = 1 << 20;
        let a = child(
            &p,
            JobLimits {
                reserve_kernel_bytes: KERNEL,
                ..frames(u64::MAX, 30)
            },
        );
        let reserved = |p: &Arc<Job>| {
            let claimed = p.claimed();
            assert_eq!(claimed.frames, start.0.frames + 30, "the reserve stays");
            assert_eq!(
                claimed.kernel_bytes,
                start.0.kernel_bytes + heap::held(p) + KERNEL,
                "the reserve and the pages A takes"
            );
        };
        reserved(&p);
        let (_, process) = spawn_exit_zero(&a).expect("exit_zero loads");
        assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
        assert_eq!(a.usage().frames, 0, "the process's frames are released");
        reserved(&p);
        drop(process);
        assert_eq!(a.usage(), ZERO, "everything the process held is released");
        reserved(&p);
        drop(a);
        // A job goes once its last page lets go of it (the deferred releases, settled here).
        crate::mm::heap::settle_releases();
        assert_eq!((p.claimed(), p.usage()), start);
    });

    ktest!(reserve_released_at_death_with_pages_left, {
        // A job dies when its last holder goes (a child job, here), even while its heap pages
        // (that child, in them) are still in use: its reserve comes back at once, its pages
        // keep their claim until they go.
        let p = child(&Job::root(), UNLIMITED);
        let start = p.claimed();
        const KERNEL: u64 = 1 << 20;
        let a = child(
            &p,
            JobLimits {
                reserve_kernel_bytes: KERNEL,
                ..frames(u64::MAX, 30)
            },
        );
        let b = child(&a, UNLIMITED);
        let pinned = Arc::clone(&a);
        assert!(heap::held(&a) > 0, "B is in A's pages");
        let claims = |reserves: bool| {
            let claimed = p.claimed();
            let (kernel, frames) = if reserves { (KERNEL, 30) } else { (0, 0) };
            assert_eq!(claimed.frames, start.frames + frames);
            let own = heap::held(&p) + heap::held(&pinned).max(kernel);
            assert_eq!(claimed.kernel_bytes, start.kernel_bytes + own);
        };
        // Its child holds it: not dead.
        drop(a);
        claims(true);
        // The child goes: A dies now, though `pinned` (as its pages would) still holds it.
        drop(b);
        claims(false);
        // Killed: dead at once, whatever holds it.
        let k = child(
            &p,
            JobLimits {
                reserve_kernel_bytes: KERNEL,
                ..UNLIMITED
            },
        );
        k.kill();
        claims(false);
        drop((k, pinned));
        crate::mm::heap::settle_releases();
        assert_eq!(p.claimed(), start);
    });

    ktest!(job_info_reports_cap_in_force, {
        // Review Focus 5 (kernel half): "no cap beyond the parent's" (u64::MAX) resolves to the
        // cap in force up the chain, never to u64::MAX; the root's pools are the top.
        let root = Job::root().limits();
        let j1 = child(&Job::root(), frames(1000, 0));
        let j2 = child(&j1, UNLIMITED);
        let j3 = child(&j2, frames(600, 0));
        for (job, frames) in [(&j1, 1000), (&j2, 1000), (&j3, 600)] {
            let caps = job.caps_in_force();
            assert_eq!(
                caps,
                JobLimits {
                    kernel_bytes: root.kernel_bytes,
                    frames,
                    processes: root.processes,
                    threads: root.threads,
                    max_priority: PRIORITY_MAX,
                    reserve_kernel_bytes: 0,
                    reserve_frames: 0,
                }
            );
        }
        // The reserves are the job's own.
        let j4 = child(&j3, frames(u64::MAX, 7));
        assert_eq!(j4.caps_in_force().reserve_frames, 7);
        assert_eq!(j4.caps_in_force().frames, 600);
        assert_eq!(Job::root().caps_in_force(), root);
    });

    /// The jobs of `concurrent_charges_keep_claimed_exact`: the open top T, reserved A and A1
    /// below it, open C beside A.
    static STORM: IrqSpinLock<Option<[Arc<Job>; 4]>> = IrqSpinLock::new(None);
    /// Seeds for the storm threads, one each.
    static STORM_SEED: AtomicU64 = AtomicU64::new(0);
    /// Charges refused inside a reserve (none may be), and outside one.
    static RESERVED_REFUSED: AtomicU64 = AtomicU64::new(0);
    static OPEN_REFUSED: AtomicU64 = AtomicU64::new(0);
    /// Charge/release pairs per storm thread.
    const STORM_PAIRS: usize = 10_000;
    /// Kernel bytes charged per unit of a frame-sized amount.
    /// Large enough that every cap below is at least [`KERNEL_BYTES_MIN`].
    const KERNEL_UNIT: u64 = 2048;

    /// The next number of a xorshift64 generator.
    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// A storm thread: [`STORM_PAIRS`] charges of random kinds and sizes at random jobs of
    /// [`STORM`], each released one charge later (so each thread holds at most two). At A and
    /// A1 at most 3 units each, so the eight held at once fit A's reserve; at T and C up to
    /// 24, which their room cannot always take.
    fn charge_storm() {
        let jobs = STORM.lock().clone().expect("a tree");
        // SeqCst: only a distinct seed per thread matters.
        let seed = STORM_SEED.fetch_add(1, Ordering::SeqCst) + 1;
        let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut previous = None;
        for _ in 0..STORM_PAIRS {
            let r = xorshift(&mut rng);
            let i = (r % 4) as usize;
            let reserved = i == 1 || i == 2;
            let units = 1 + (r >> 8) % if reserved { 3 } else { 24 };
            let (kind, amount) = if (r >> 20) & 1 == 0 {
                (ChargeKind::Frames, units)
            } else {
                (ChargeKind::KernelBytes, units * KERNEL_UNIT)
            };
            let charge = match Job::charge(&jobs[i], kind, amount) {
                Ok(charge) => Some(charge),
                Err(_) => {
                    let refused = if reserved {
                        &RESERVED_REFUSED
                    } else {
                        &OPEN_REFUSED
                    };
                    refused.fetch_add(1, Ordering::SeqCst);
                    None
                }
            };
            drop(core::mem::replace(&mut previous, charge));
        }
    }

    ktest!(concurrent_charges_keep_claimed_exact, {
        // Four threads on four cores charge and release at once at four jobs of a tree with
        // reserves (frames, and kernel bytes in units of 64):
        //   T: 88 units, no reserve; A below T: cap = reserve = 40 units (plus its child's
        //   pages in kernel bytes); A1 below A: reserve 8 units; C below T: no cap, no reserve.
        // A's subtree claims at most 8 x 3 + 8 = 32 units, inside its reserve, so no charge at
        // A or A1 may fail; T and C share the 48 units T has left, and do run out. Afterwards
        // every claim and usage is back where it started.
        let units = |n: u64| (n, n * KERNEL_UNIT);
        let caps = |(frames, kernel): (u64, u64), (rf, rk): (u64, u64)| JobLimits {
            frames,
            kernel_bytes: kernel,
            reserve_frames: rf,
            reserve_kernel_bytes: rk,
            ..UNLIMITED
        };
        let (t88, a40, a1) = (units(88), units(40), units(8));
        // Each child's pages at its parent take at most its headroom.
        let t = child(
            &Job::root(),
            caps((t88.0, t88.1 + 3 * JOB_HEADROOM), (0, 0)),
        );
        let a_cap = (a40.0, a40.1 + JOB_HEADROOM);
        let a = child(&t, caps(a_cap, a_cap));
        let a1 = child(&a, caps((u64::MAX, u64::MAX), a1));
        let c = child(&t, UNLIMITED);
        let jobs = [t, a, a1, c];
        let before = jobs.each_ref().map(|j| (j.claimed(), j.usage()));
        *STORM.lock() = Some(jobs.each_ref().map(|j| Arc::clone(j)));
        RESERVED_REFUSED.store(0, Ordering::SeqCst);
        OPEN_REFUSED.store(0, Ordering::SeqCst);
        let cores = crate::arch::smp::cores();
        let threads: Vec<_> = (0..4)
            .map(|i| {
                crate::sched::spawn_kernel_on(i % cores, charge_storm, "charge-storm")
                    .expect("room for a thread")
            })
            .collect();
        // Bounded: a storm thread stuck (a lost wakeup, say) fails here, by name, rather than
        // stalling the boot until its timeout.
        for id in threads {
            crate::sched::join_within(id, 60_000_000_000);
        }
        let parked = STORM.lock().take();
        drop(parked);
        let (reserved, open) = (
            RESERVED_REFUSED.load(Ordering::SeqCst),
            OPEN_REFUSED.load(Ordering::SeqCst),
        );
        crate::klog::kinfo!(
            tag: "job",
            "charge storm: {} pairs, {open} refused outside a reserve, {reserved} inside",
            4 * STORM_PAIRS
        );
        assert_eq!(reserved, 0, "a charge inside a reserve was refused");
        assert_eq!(jobs.each_ref().map(|j| (j.claimed(), j.usage())), before);
    });

    ktest!(apps_follow_the_flag, {
        // The root is an app: its own.
        let root = Job::root();
        assert_eq!((root.id(), root.app()), (1, 1));
        // A new app's id is its own job id; a job made without the flag is in its parent's.
        let a = Job::new_child(&root, UNLIMITED, true).expect("room for a job");
        assert_eq!(a.app(), a.id());
        assert_ne!(a.id(), root.id());
        let b = Job::new_child(&a, UNLIMITED, false).expect("room for a job");
        assert_eq!(b.app(), a.id());
        assert_ne!(b.id(), a.id());
        let c = Job::new_child(&b, UNLIMITED, false).expect("room for a job");
        assert_eq!(c.app(), a.id());
        let plain = child(&root, UNLIMITED);
        assert_eq!(plain.app(), root.id());
        // Ids only go up, so none repeats, even after its job is gone.
        let mut last = c.id().max(plain.id());
        for i in 0..1000 {
            let j = Job::new_child(&a, UNLIMITED, i % 2 == 0).expect("room for a job");
            assert!(j.id() > last, "job id {} after {last}", j.id());
            assert_eq!(j.app(), if i % 2 == 0 { j.id() } else { a.id() });
            last = j.id();
        }
    });

    ktest!(suspend_counts_each_job_once, {
        // A token raises the count of every job of its subtree by one, a child made while its
        // parent is suspended starts with the parent's count, and closing the tokens brings
        // every count back to 0, in any order.
        let a = child(&Job::root(), UNLIMITED);
        let b = child(&a, UNLIMITED);
        let counts =
            |jobs: &[&Arc<Job>]| jobs.iter().map(|j| j.suspend_count()).collect::<Vec<_>>();
        let first = SuspendToken::new(&a, &a).expect("room for a token");
        assert_eq!(counts(&[&a, &b]), [1, 1]);
        assert_eq!(Job::root().suspend_count(), 0, "only the subtree");
        let c = child(&b, UNLIMITED);
        assert_eq!(c.suspend_count(), 1, "made while suspended");
        let second = SuspendToken::new(&b, &a).expect("room for a token");
        assert_eq!(counts(&[&a, &b, &c]), [1, 2, 2]);
        drop(first);
        assert_eq!(counts(&[&a, &b, &c]), [0, 1, 1]);
        let d = child(&a, UNLIMITED);
        assert_eq!(d.suspend_count(), 0);
        drop(second);
        assert_eq!(counts(&[&a, &b, &c, &d]), [0, 0, 0, 0]);
        // A killed job cannot be suspended; nothing changes.
        b.kill();
        assert_eq!(SuspendToken::new(&c, &a).err(), Some(Error::Invalid));
        assert_eq!(counts(&[&a, &b, &c, &d]), [0, 0, 0, 0]);
        // The token is charged to the job given, and released with it.
        let before = d.usage().kernel_bytes;
        let token = SuspendToken::new(&a, &d).expect("room for a token");
        assert!(d.usage().kernel_bytes > before);
        drop(token);
        heap::settle_releases();
        assert_eq!(d.usage().kernel_bytes, before);
    });

    /// The top job of `suspend_walks_race_new_jobs`.
    static RACE_TOP: IrqSpinLock<Option<Arc<Job>>> = IrqSpinLock::new(None);
    /// Rounds of each side of `suspend_walks_race_new_jobs`.
    const RACE_ROUNDS: usize = 2000;
    /// Jobs the maker keeps alive at most.
    const RACE_KEPT: usize = 16;

    /// Makes and drops suspend tokens on the top job, [`RACE_ROUNDS`] times.
    fn race_tokens() {
        let top = RACE_TOP.lock().clone().expect("a top job");
        for _ in 0..RACE_ROUNDS {
            let token = SuspendToken::new(&top, &top).expect("room for a token");
            crate::sched::yield_now();
            drop(token);
        }
    }

    /// Makes child jobs below the top job or below a job it keeps, keeping at most
    /// [`RACE_KEPT`] (dropping one at random past that), [`RACE_ROUNDS`] times; parks the jobs
    /// it keeps at the end in [`RACE_KEPT_JOBS`].
    fn race_jobs() {
        let top = RACE_TOP.lock().clone().expect("a top job");
        let mut rng = 0x2545_f491_4f6c_dd1d_u64;
        let mut kept: Vec<LiveJob> = Vec::new();
        for _ in 0..RACE_ROUNDS {
            let r = xorshift(&mut rng);
            let parent = if kept.is_empty() || r.is_multiple_of(3) {
                &top
            } else {
                // One of the older half of those it keeps, so that chains grow a few levels.
                &*kept[(r >> 8) as usize % kept.len().div_ceil(2)]
            };
            if parent.depth >= JOB_DEPTH_MAX {
                continue;
            }
            let job = Job::new_child(parent, UNLIMITED, false).expect("room for a job");
            if kept.len() == RACE_KEPT {
                kept.swap_remove((r >> 16) as usize % RACE_KEPT);
            }
            kept.push(job);
        }
        *RACE_KEPT_JOBS.lock() = Some(kept);
    }

    /// The jobs `race_jobs` kept, for the test to check.
    static RACE_KEPT_JOBS: IrqSpinLock<Option<Vec<LiveJob>>> = IrqSpinLock::new(None);

    ktest!(suspend_walks_race_new_jobs, {
        // Tokens made and closed on one core while jobs are made (and dropped) below the same
        // job on another: each job gets exactly one step up and one down per token, whether
        // its parent's walk visits it or it copies the count as it is listed. Afterwards no
        // job is left suspended. Counting a child made between its parent's step and the
        // walk's visit twice (once copied, once stepped) would leave it at 1.
        let top = child(&Job::root(), UNLIMITED);
        *RACE_TOP.lock() = Some(Arc::clone(&top));
        let cores = crate::arch::smp::cores();
        let threads = [
            crate::sched::spawn_kernel_on(0, race_tokens, "race-tokens"),
            crate::sched::spawn_kernel_on(1 % cores, race_jobs, "race-jobs"),
        ];
        for id in threads {
            crate::sched::join_within(id.expect("room for a thread"), 60_000_000_000);
        }
        drop(RACE_TOP.lock().take());
        let kept = RACE_KEPT_JOBS.lock().take().expect("the kept jobs");
        assert_eq!(top.suspend_count(), 0);
        let left: Vec<(u64, u32)> = kept
            .iter()
            .map(|j| (j.id(), j.suspend_count()))
            .filter(|&(_, n)| n != 0)
            .collect();
        assert!(left.is_empty(), "jobs left suspended (id, count): {left:?}");
        let mut all = 0;
        top.for_each_job(&mut |job| {
            all += 1;
            assert_eq!(job.suspend_count(), 0, "job {} left suspended", job.id());
        });
        assert!(all > 1);
        crate::klog::kinfo!(tag: "job", "suspend race: {RACE_ROUNDS} tokens, {all} jobs left");
    });

    /// How many children `job_walks_hold_bounded`'s job has.
    const WALKED_CHILDREN: usize = 256;

    ktest!(job_walks_hold_bounded, {
        // Invariant L7: a job with 256 children. Suspend walks (up and down, four times), a
        // full walk and a kill's walk take a batch of children per hold of the job's lists
        // lock, found from where the last batch ended, so no hold looks at more than `BATCH`
        // (8) entries: finding each batch by scanning the list from its head took 256 steps a
        // hold. Tokens, measured apart, add only their allocation (at most a heap operation's
        // 32 steps).
        use crate::sched::budget::{self, HEAP_STEP_BUDGET};
        let top = child(&Job::root(), UNLIMITED);
        let children: Vec<_> = (0..WALKED_CHILDREN)
            .map(|_| child(&top, UNLIMITED))
            .collect();
        budget::reset_max_hold();
        budget::measure_holds_here(true);
        for _ in 0..4 {
            top.suspend_walk_alone(true);
            top.suspend_walk_alone(false);
        }
        let mut seen = 0;
        top.for_each_job(&mut |_| seen += 1);
        budget::measure_holds_here(false);
        let walk_hold = budget::max_hold();
        budget::reset_max_hold();
        budget::measure_holds_here(true);
        for _ in 0..4 {
            drop(SuspendToken::new(&top, &top).expect("room for a token"));
        }
        budget::measure_holds_here(false);
        let token_hold = budget::max_hold();
        budget::reset_max_hold();
        budget::measure_holds_here(true);
        top.kill();
        budget::measure_holds_here(false);
        let kill_hold = budget::max_hold();
        crate::klog::kinfo!(tag: "budget", "with {WALKED_CHILDREN} child jobs: a walk held the lists lock for at most {walk_hold} steps, a kill {kill_hold}; a token's holds {token_hold}");
        assert_eq!(seen, WALKED_CHILDREN + 1, "every job once");
        assert!(
            children
                .iter()
                .all(|c| c.is_killed() && c.suspend_count() == 0),
            "a child was missed"
        );
        for (what, hold) in [("walk", walk_hold), ("kill", kill_hold)] {
            assert!(
                (1..=BATCH as u64).contains(&hold),
                "a {what} held a lists lock for {hold} steps"
            );
        }
        assert!(
            (1..=HEAP_STEP_BUDGET).contains(&token_hold),
            "a token's walk or allocation held a lock for {token_hold} steps"
        );
        drop(children);
        drop(top);
    });

    ktest!(pids_never_repeat, {
        let job = child(&Job::root(), UNLIMITED);
        let mut last = 0;
        for _ in 0..50 {
            let (pid, process) = spawn_exit_zero(&job).expect("exit_zero loads");
            assert!(pid > last, "pid {pid} after {last}");
            last = pid;
            assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
            assert!(job.pids().is_empty());
        }
    });
}
