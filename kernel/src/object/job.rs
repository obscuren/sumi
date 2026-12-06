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
//! A job's own bookkeeping is charged too. Its lists of processes and of child jobs are linked
//! lists, so each entry is an allocation of its own, made and freed with the process or job it
//! names and paid for by that object's charge: a child job costs its parent [`JOB_BYTES`],
//! and a process includes [`PID_ENTRY_BYTES`] in its own charge. So a job's usage returns
//! exactly to where it was once a process or child job it gained is gone.

use alloc::collections::LinkedList;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::{Error, JobLimits};

use crate::mm::{heap, pmm};
use crate::sync::IrqSpinLock;

/// What a [`Charge`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeKind {
    /// Kernel heap memory, in bytes.
    KernelBytes,
    /// Physical 4 KiB frames.
    Frames,
    /// Processes.
    Processes,
}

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
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests until job_create
const JOB_BYTES: u64 =
    (size_of::<Job>() + 2 * size_of::<usize>()) as u64 + entry_bytes::<Weak<Job>>();

/// What a process's entry in its job's list of processes takes; the process pays for it.
pub const PID_ENTRY_BYTES: u64 = entry_bytes::<u64>();

/// A node of the job tree.
pub struct Job {
    parent: Option<Arc<Job>>,
    /// Indexed by `ChargeKind as usize`; `u64::MAX` is no limit beyond the parent's.
    limits: [u64; 3],
    /// Usage of the whole subtree, indexed like `limits`.
    usage: [AtomicU64; 3],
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
    /// Pids of the live processes in this job (not in its children).
    pids: LinkedList<u64>,
    children: LinkedList<Weak<Job>>,
}

static ROOT: spin::Once<Arc<Job>> = spin::Once::new();

impl Job {
    fn new(parent: Option<Arc<Job>>, limits: JobLimits, cost: Option<Charge>) -> Job {
        Job {
            parent,
            limits: [limits.kernel_bytes, limits.frames, limits.processes],
            usage: [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)],
            lists: IrqSpinLock::new(Lists {
                pids: LinkedList::new(),
                children: LinkedList::new(),
            }),
            _cost: cost,
        }
    }

    /// Creates the root job, with every resource left once the kernel's reserve is set aside:
    /// the kernel heap less 8 MiB, and the frames free now less 1024. Call once, at boot.
    pub fn init_root() -> &'static Arc<Job> {
        assert!(ROOT.get().is_none(), "job: init_root called twice");
        let limits = JobLimits {
            kernel_bytes: heap::HEAP_SIZE - KERNEL_HEAP_RESERVE,
            frames: (pmm::free_frames() as u64).saturating_sub(KERNEL_FRAME_RESERVE),
            processes: u64::MAX,
        };
        ROOT.call_once(|| Arc::new(Job::new(None, limits, None)))
    }

    /// The root job.
    pub fn root() -> Arc<Job> {
        ROOT.get().expect("job: used before init_root").clone()
    }

    /// A new job below `parent` with `limits` (each counts the new job's whole subtree, on top
    /// of every ancestor's limit). It costs `parent` [`JOB_BYTES`], charged before anything is
    /// allocated; `NoMemory` if that does not fit.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests until job_create
    pub fn new_child(parent: &Arc<Job>, limits: JobLimits) -> Result<Arc<Job>, Error> {
        let cost = Job::charge(parent, ChargeKind::KernelBytes, JOB_BYTES)?;
        let child = Arc::new(Job::new(Some(parent.clone()), limits, Some(cost)));
        parent
            .lists
            .lock()
            .children
            .push_back(Arc::downgrade(&child));
        Ok(child)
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

    /// Current usage of this job's subtree.
    pub fn usage(&self) -> JobLimits {
        let [kernel_bytes, frames, processes] =
            self.usage.each_ref().map(|u| u.load(Ordering::Acquire));
        JobLimits {
            kernel_bytes,
            frames,
            processes,
        }
    }

    /// This job's own limits.
    pub fn limits(&self) -> JobLimits {
        let [kernel_bytes, frames, processes] = self.limits;
        JobLimits {
            kernel_bytes,
            frames,
            processes,
        }
    }

    /// The pids of the live processes in this job (not in its children).
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn pids(&self) -> Vec<u64> {
        self.lists.lock().pids.iter().copied().collect()
    }

    /// Records process `pid` as one of this job's. The process has already charged
    /// [`PID_ENTRY_BYTES`] for the entry, and calls [`remove_process`](Job::remove_process)
    /// when it dies.
    pub fn add_process(&self, pid: u64) {
        self.lists.lock().pids.push_back(pid);
    }

    /// Forgets process `pid` (when it dies).
    pub fn remove_process(&self, pid: u64) {
        remove_first(&mut self.lists.lock().pids, |&p| p == pid);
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

/// Removes the first element of `list` that `pick` selects, if any, without allocating.
fn remove_first<T>(list: &mut LinkedList<T>, pick: impl FnMut(&T) -> bool) {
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
        debug_assert!(lists.pids.is_empty() && lists.children.is_empty());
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
    use sumi_abi::{Error, JobLimits};

    use super::*;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::ExitStatus;
    use crate::user::TEST_EXIT_ZERO_ELF;
    use crate::user::identity::Identity;
    use crate::user::process::{self, Process, SpawnError, spawn_with_log};

    const UNLIMITED: JobLimits = JobLimits::UNLIMITED;
    const ZERO: JobLimits = JobLimits {
        kernel_bytes: 0,
        frames: 0,
        processes: 0,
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
        ];
        for (job, before) in jobs.iter().zip(before) {
            let u = job.usage();
            assert_eq!(
                (u.kernel_bytes, u.frames, u.processes),
                (
                    before.kernel_bytes + 100,
                    before.frames + 3,
                    before.processes + 1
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
