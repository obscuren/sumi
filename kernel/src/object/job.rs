//! Jobs: the tree every process belongs to, with resource limits and accounting.
//!
//! # Accounting
//!
//! Each job counts the usage of its whole subtree, one counter per [`ChargeKind`]. Whatever
//! the kernel allocates on behalf of a process is charged *before* it is allocated, to the
//! process's job and to every ancestor, by [`Job::charge`]; if any of them would pass its
//! limit, nothing is charged and the caller gets `NoMemory` without allocating. The returned
//! [`Charge`] lives inside the object it pays for and releases exactly what it holds when it
//! is dropped, so every charge is released once, when its object dies. A charge holds its job,
//! so a job outlives everything charged to it.
//!
//! Charging is lock-free: each level's counter is raised by compare-exchange only while it
//! stays within that level's limit, and if a level refuses, the levels below it that were
//! already raised are lowered again. A counter therefore never passes its limit, and it can
//! be taken from under any lock.
//!
//! The root job's limits leave a reserve of kernel heap and frames for the kernel itself (see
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
//! names and paid for by that object's charge: a child job costs its parent [`JOB_BYTES`],
//! and a process includes [`PID_ENTRY_BYTES`] in its own charge. So a job's usage returns
//! exactly to where it was once a process or child job it gained is gone.
//!
//! # The tree
//!
//! A job holds its parent; its lists hold its children and processes only weakly, so a job
//! lives while a handle, a process, a child or a charge holds it. The tree is at most
//! [`JOB_DEPTH_MAX`] levels deep below the root, which bounds every walk down it (and the
//! chain of drops when a leaf goes).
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
//! Walks down the subtree ([`Job::kill`], [`Job::for_each_pid`], [`Job::find_process`]) take a
//! job's list a few entries at a time ([`BATCH`]) under its lock, and do their work after
//! releasing it: an object found through a weak entry may be dropped by the walk, and its
//! `Drop` takes the lock of the list it is in. Entries are taken in increasing order of a key
//! (the pid, or the child's address), so a walk visits once every entry present throughout,
//! whatever is added or removed meanwhile.
//!
//! # Locks
//!
//! A job's lists lock is a leaf: nothing is taken under it, and nothing is dropped under it
//! but the entry being unlinked. It is never taken in interrupt context: the drops that unlink
//! a process or a child job (and release the charges that hold a job) all run in thread
//! context, the deferred-work thread's among them (`sched::deferred`). Charging takes no lock.

use alloc::collections::LinkedList;
use alloc::sync::{Arc, Weak};
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sumi_abi::{Error, JOB_DEPTH_MAX, JobLimits, PRIORITY_MAX};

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

/// The heap a linked-list entry holding a `T` takes: two links and the element.
pub const fn entry_bytes<T>() -> u64 {
    size_of::<(usize, usize, T)>() as u64
}

/// What a child job costs its parent: the job itself in its `Arc`, and its entry in the
/// parent's list of children.
const JOB_BYTES: u64 =
    (size_of::<Job>() + 2 * size_of::<usize>()) as u64 + entry_bytes::<Weak<Job>>();

/// What a process's entry in its job's list of processes takes; the process pays for it.
pub const PID_ENTRY_BYTES: u64 = entry_bytes::<(u64, Weak<Process>)>();

/// How many entries of a job's list a walk takes at a time (see the module docs).
const BATCH: usize = 8;

/// A node of the job tree.
pub struct Job {
    parent: Option<Arc<Job>>,
    /// Levels below the root (which is 0); at most [`JOB_DEPTH_MAX`].
    depth: usize,
    /// Indexed by `ChargeKind as usize`; `u64::MAX` is no limit beyond the parent's.
    limits: [u64; KINDS],
    /// The job's own priority ceiling (`u64::MAX`: the parent's); see
    /// [`Job::effective_max_priority`].
    max_priority: u64,
    /// Usage of the whole subtree, indexed like `limits`.
    usage: [AtomicU64; KINDS],
    /// Set by [`Job::kill`], while it holds `lists`' lock, and never cleared; read without a
    /// lock (see "Killing" in the module docs).
    killed: AtomicBool,
    lists: IrqSpinLock<Lists>,
    /// What this job costs its parent (`None` for the root).
    _cost: Option<Charge>,
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Job")
            .field("usage", &self.usage())
            .finish_non_exhaustive()
    }
}

/// The processes and child jobs of a job; each entry is paid for by what it names.
struct Lists {
    /// The live processes in this job (not in its children), with their pids.
    processes: LinkedList<(u64, Weak<Process>)>,
    children: LinkedList<Weak<Job>>,
}

static ROOT: spin::Once<Arc<Job>> = spin::Once::new();

impl Job {
    fn new(parent: Option<Arc<Job>>, limits: JobLimits, cost: Option<Charge>) -> Job {
        Job {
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
            killed: AtomicBool::new(false),
            lists: IrqSpinLock::new(Lists {
                processes: LinkedList::new(),
                children: LinkedList::new(),
            }),
            _cost: cost,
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
        };
        ROOT.call_once(|| Arc::new(Job::new(None, limits, None)))
    }

    /// The root job.
    pub fn root() -> Arc<Job> {
        ROOT.get().expect("job: used before init_root").clone()
    }

    /// A new job below `parent` with `limits` (each counts the new job's whole subtree, on top
    /// of every ancestor's limit). It costs `parent` [`JOB_BYTES`], charged before anything is
    /// allocated. `Invalid` if `parent` or an ancestor has been killed; `NoMemory` if the cost
    /// does not fit, or if `parent` is [`JOB_DEPTH_MAX`] levels below the root already.
    pub fn new_child(parent: &Arc<Job>, limits: JobLimits) -> Result<Arc<Job>, Error> {
        if parent.is_killed() {
            return Err(Error::Invalid);
        }
        if parent.depth >= JOB_DEPTH_MAX {
            return Err(Error::NoMemory);
        }
        let cost = Job::charge(parent, ChargeKind::KernelBytes, JOB_BYTES)?;
        let child = Arc::new(Job::new(Some(parent.clone()), limits, Some(cost)));
        parent
            .lists
            .lock()
            .children
            .push_back(Arc::downgrade(&child));
        // Listed first, then checked again (see the module docs): a kill that this check
        // misses walks `parent`'s children later and marks this one.
        if parent.is_killed() {
            // Dropped with no lock held; it leaves the list again and releases its cost.
            drop(child);
            return Err(Error::Invalid);
        }
        Ok(child)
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

    /// Charges `amount` of `kind` to `job` and every ancestor, or to none of them: `NoMemory`
    /// if any would pass its limit. Dropping the returned charge releases it.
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
        // Charge, then check, in this order. The flags are stored and loaded `SeqCst`, and
        // the charge's counter updates are `AcqRel`, so the check cannot move above the
        // charge. In the single order of `SeqCst` operations either a flag's store comes first
        // and the check sees it (the charge is dropped, released, on the way out), or the
        // check comes first, and the charge, sequenced before it, was made before the kill
        // marked the job: like any charge made before a kill, it lasts until what it pays for
        // goes. Checking first would let a charge land any time after the kill.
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

    /// Records `process`, whose pid is `pid`, as one of this job's. The process has already
    /// charged [`PID_ENTRY_BYTES`] for the entry, and calls
    /// [`remove_process`](Job::remove_process) when it dies.
    pub fn add_process(&self, pid: u64, process: Weak<Process>) {
        self.lists.lock().processes.push_back((pid, process));
    }

    /// Forgets process `pid` (when it dies).
    pub fn remove_process(&self, pid: u64) {
        remove_first(&mut self.lists.lock().processes, |&(p, _)| p == pid);
    }

    /// Calls `f` with each job of this job's subtree, this one first, holding no lock (see the
    /// module docs). Recurses at most [`JOB_DEPTH_MAX`] levels.
    fn for_each_job(self: &Arc<Self>, f: &mut dyn FnMut(&Arc<Job>)) {
        f(self);
        let mut after = 0;
        loop {
            let batch = next_batch(
                &self.lists.lock().children,
                |child| Weak::as_ptr(child).addr() as u64,
                after,
                Weak::upgrade,
            );
            if batch[0].is_none() {
                return;
            }
            for (key, child) in batch.iter().flatten() {
                after = *key;
                if let Some(child) = child {
                    child.for_each_job(f);
                }
            }
            // `batch` is dropped here, with no lock held: it may hold a job's last reference.
        }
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
    /// docs).
    pub fn kill(self: &Arc<Self>) {
        self.for_each_job(&mut |job| {
            {
                let _lists = job.lists.lock();
                // Under the list's lock, which is what pairs it with a spawn's check (see
                // "Killing" in the module docs). SeqCst: see `charge_live`.
                job.killed.store(true, Ordering::SeqCst);
            }
            job.for_each_own_entry(&mut |_, process| {
                if let Some(process) = process.upgrade() {
                    process.kill();
                }
            });
        });
    }

    /// Adds `amount` to the `kind` counter of this job and of every ancestor, or to none.
    fn raise(&self, kind: ChargeKind, amount: u64) -> Result<(), Error> {
        let k = kind as usize;
        let mut level = Some(self);
        while let Some(job) = level {
            let limit = job.limits[k];
            let raised = job.usage[k].fetch_update(Ordering::AcqRel, Ordering::Acquire, |u| {
                u.checked_add(amount).filter(|&n| n <= limit)
            });
            if raised.is_err() {
                // Lower the levels below `job` again.
                let mut below = self;
                while !core::ptr::eq(below, job) {
                    below.usage[k].fetch_sub(amount, Ordering::AcqRel);
                    below = below.parent.as_deref().expect("`job` is an ancestor");
                }
                return Err(Error::NoMemory);
            }
            level = job.parent.as_deref();
        }
        Ok(())
    }

    /// Takes `amount` off the `kind` counter of this job and of every ancestor.
    fn lower(&self, kind: ChargeKind, amount: u64) {
        let k = kind as usize;
        let mut level = Some(self);
        while let Some(job) = level {
            let before = job.usage[k].fetch_sub(amount, Ordering::AcqRel);
            debug_assert!(before >= amount, "job: {kind:?} released more than charged");
            level = job.parent.as_deref();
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
pub fn remove_first<T>(list: &mut LinkedList<T>, pick: impl FnMut(&T) -> bool) {
    if let Some(i) = list.iter().position(pick) {
        let mut tail = list.split_off(i);
        tail.pop_front();
        list.append(&mut tail);
    }
}

impl Drop for Job {
    /// Leaves the parent's list of children. Every process and every child holds its job, and
    /// every charge its job, so nothing is left in the lists or charged.
    fn drop(&mut self) {
        let lists = self.lists.get_mut();
        debug_assert!(lists.processes.is_empty() && lists.children.is_empty());
        debug_assert_eq!(
            self.usage(),
            JobLimits::default(),
            "job: dropped while charged"
        );
        if let Some(parent) = &self.parent {
            let me: *const Job = self;
            remove_first(&mut parent.lists.lock().children, |w| w.as_ptr() == me);
        }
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
    /// A charge of nothing to `job`, to [`grow`](Charge::grow) later.
    pub fn zero(job: &Arc<Job>, kind: ChargeKind) -> Charge {
        Charge {
            job: job.clone(),
            kind,
            amount: 0,
        }
    }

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
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.job.lower(self.kind, self.amount);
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
    };

    fn child(parent: &Arc<Job>, limits: JobLimits) -> Arc<Job> {
        Job::new_child(parent, limits).expect("room for a job")
    }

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
        )
        .expect("exit_zero loads");
        // Before it starts, everything it will use is charged.
        let ready = job.usage();
        assert_eq!(ready.processes, 1);
        // At least its kernel stack and its user stack, and its handle table.
        assert!(ready.frames >= 32, "{ready:?}");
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
        assert_eq!(Job::new_child(&job, UNLIMITED).err(), Some(Error::Invalid));
        assert_eq!(
            Job::new_child(&below, UNLIMITED).err(),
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
            process::prepare(job, TEST_EXIT_ZERO_ELF, "x", Identity::ROOT, 0, b"")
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
        let mut chain = alloc::vec![Job::root()];
        let mut ended = None;
        for _ in 0..JOB_DEPTH_MAX + 5 {
            match Job::new_child(chain.last().unwrap(), UNLIMITED) {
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
        let top = chain[1].clone();
        // Dropping all but the deepest leaves the chain held by it alone; dropping it then
        // frees the whole chain.
        let leaf = chain.pop().unwrap();
        chain.truncate(1);
        let before = Job::root().usage().kernel_bytes;
        assert_eq!(
            top.usage().kernel_bytes,
            (JOB_DEPTH_MAX as u64 - 1) * JOB_BYTES
        );
        drop(top);
        drop(leaf);
        assert_eq!(
            Job::root().usage().kernel_bytes,
            before - JOB_DEPTH_MAX as u64 * JOB_BYTES
        );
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
