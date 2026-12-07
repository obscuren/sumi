//! A core's ready threads: one FIFO queue per priority level and a mask of the non-empty
//! levels, so the next thread is one bit scan away.
//!
//! The queues are intrusive: a thread's [`Link`] (in the `Thread`) chains it to the next one
//! at its level, so pushing and popping never allocate. A wake-up runs in interrupt context and
//! can therefore never fail. Each queued thread is an `Arc<Thread>` turned into a raw pointer
//! (`Arc::into_raw`): the queue owns that reference until the thread leaves it.

use alloc::sync::Arc;
use core::ptr;
use core::sync::atomic::Ordering;

use super::thread::Thread;

/// The kernel's own level, above every user level (0 to 31): kernel threads run here, so no
/// user thread can starve them.
pub const KERNEL_PRIORITY: u8 = 32;

/// Levels `0..=KERNEL_PRIORITY`.
const LEVELS: usize = KERNEL_PRIORITY as usize + 1;
const _: () = assert!(LEVELS <= u64::BITS as usize, "the mask has a bit per level");

/// A thread's place in a run queue. Touched only under the lock of the queue holding the
/// thread; a thread is in at most one queue (asserted).
pub struct Link {
    /// The thread after it at its level; null at the tail.
    next: *const Thread,
    /// The level it is queued at.
    level: u8,
    queued: bool,
}

impl Link {
    pub const fn new() -> Link {
        Link {
            next: ptr::null(),
            level: 0,
            queued: false,
        }
    }
}

/// One FIFO per level, a mask of the non-empty ones and a count of the threads queued.
pub struct RunQueue {
    heads: [*const Thread; LEVELS],
    tails: [*const Thread; LEVELS],
    /// Bit `l` is set while level `l` is non-empty.
    mask: u64,
    ready_count: usize,
}

// SAFETY: the raw pointers are `Arc<Thread>`s the queue owns (see the module docs), and a
// thread's `Link` is only touched under the lock of the queue that holds it, which the queue's
// own lock is (it lives in an `IrqSpinLock`): moving the queue to another core moves that
// ownership with it.
unsafe impl Send for RunQueue {}

impl RunQueue {
    pub const fn new() -> RunQueue {
        RunQueue {
            heads: [ptr::null(); LEVELS],
            tails: [ptr::null(); LEVELS],
            mask: 0,
            ready_count: 0,
        }
    }

    /// Queues `t` at the back of `level` (at most [`KERNEL_PRIORITY`]).
    pub fn push(&mut self, t: Arc<Thread>, level: u8) {
        assert!(level <= KERNEL_PRIORITY, "sched: no level {level}");
        let l = usize::from(level);
        let t = Arc::into_raw(t);
        // SAFETY: `t` is live (we own a reference) and, not being queued (asserted), its link
        // is not touched by any other queue; this one is locked by our caller (`&mut self`).
        let link = unsafe { &mut *(*t).link() };
        assert!(!link.queued, "sched: a thread queued twice");
        *link = Link {
            next: ptr::null(),
            level,
            queued: true,
        };
        if self.tails[l].is_null() {
            self.heads[l] = t;
        } else {
            // SAFETY: the tail is a thread this queue holds, so its link is ours.
            unsafe { (*(*self.tails[l]).link()).next = t };
        }
        self.tails[l] = t;
        self.mask |= 1 << l;
        self.ready_count += 1;
    }

    /// The highest non-empty level.
    pub fn highest(&self) -> Option<u8> {
        (self.mask != 0).then(|| (u64::BITS - 1 - self.mask.leading_zeros()) as u8)
    }

    /// How many threads are queued.
    pub fn ready_count(&self) -> usize {
        self.ready_count
    }

    /// Takes the thread at the front of the highest non-empty level.
    pub fn pop_highest(&mut self) -> Option<Arc<Thread>> {
        let l = self.highest()?;
        let head = self.heads[usize::from(l)];
        // SAFETY: a non-empty level's head is a thread this queue holds.
        Some(unsafe { self.unlink(head, ptr::null()) })
    }

    /// Takes the frontmost thread of the highest level that has one not still switching out on
    /// some core (`on_cpu`), for a core stealing work.
    #[cfg(feature = "ktest")]
    pub fn steal_highest_not_on_cpu(&mut self) -> Option<Arc<Thread>> {
        self.steal_above(None)
    }

    /// [`RunQueue::steal_highest_not_on_cpu`] among the levels above `floor` only (all levels
    /// for `None`): what a core may take from another one's queue.
    pub fn steal_above(&mut self, floor: Option<u8>) -> Option<Arc<Thread>> {
        // The levels above `floor`: bits `floor + 1` and up (`floor` is at most 32).
        let mut levels = match floor {
            Some(f) => {
                assert!(f <= KERNEL_PRIORITY, "sched: no level {f}");
                self.mask & !((2u64 << f) - 1)
            }
            None => self.mask,
        };
        while levels != 0 {
            let l = u64::BITS - 1 - levels.leading_zeros();
            levels &= !(1 << l);
            let (mut prev, mut at) = (ptr::null(), self.heads[l as usize]);
            while !at.is_null() {
                // SAFETY: `at` is a thread this queue holds; its link is ours.
                let t = unsafe { &*at };
                // Acquire, paired with the Release that clears it: see `schedule`.
                if !t.on_cpu.load(Ordering::Acquire) {
                    // SAFETY: `at` is held here, `prev` precedes it at its level.
                    return Some(unsafe { self.unlink(at, prev) });
                }
                prev = at;
                // SAFETY: as above.
                at = unsafe { (*t.link()).next };
            }
        }
        None
    }

    /// Takes `t` out of this queue, if it is here.
    pub fn remove(&mut self, t: &Thread) -> Option<Arc<Thread>> {
        let target: *const Thread = t;
        for head in self.heads {
            let (mut prev, mut at) = (ptr::null(), head);
            while !at.is_null() {
                if at == target {
                    // SAFETY: `at` is held here, `prev` precedes it at its level.
                    return Some(unsafe { self.unlink(at, prev) });
                }
                prev = at;
                // SAFETY: `at` is a thread this queue holds; its link is ours.
                at = unsafe { (*(*at).link()).next };
            }
        }
        None
    }

    /// Unlinks `t` and hands back the queue's reference to it.
    ///
    /// # Safety
    ///
    /// `t` is a thread this queue holds, and `prev` is the thread just before it at its level
    /// (null if `t` is the head).
    unsafe fn unlink(&mut self, t: *const Thread, prev: *const Thread) -> Arc<Thread> {
        // SAFETY: `t` is held here (the caller's contract), so its link is ours.
        let link = unsafe { &mut *(*t).link() };
        let l = usize::from(link.level);
        if prev.is_null() {
            self.heads[l] = link.next;
        } else {
            // SAFETY: `prev` is held here too.
            unsafe { (*(*prev).link()).next = link.next };
        }
        if self.tails[l] == t {
            self.tails[l] = prev;
        }
        if self.heads[l].is_null() {
            self.mask &= !(1 << l);
        }
        self.ready_count -= 1;
        *link = Link::new();
        // SAFETY: `push` made `t` with `Arc::into_raw`, and that reference leaves the queue now.
        unsafe { Arc::from_raw(t) }
    }
}

impl Drop for RunQueue {
    fn drop(&mut self) {
        while let Some(t) = self.pop_highest() {
            drop(t);
        }
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;

    use super::*;
    use crate::ktest::ktest;

    extern "C" fn never_runs(_: usize) -> ! {
        unreachable!("an unstarted test thread ran")
    }

    fn thread() -> Arc<Thread> {
        Thread::new("rq-test", never_runs, 0, KERNEL_PRIORITY, None, None).expect("a thread")
    }

    ktest!(runqueue_levels_and_steal, {
        let ts: Vec<Arc<Thread>> = (0..5).map(|_| thread()).collect();
        let mut rq = RunQueue::new();
        assert_eq!((rq.highest(), rq.pop_highest().is_none()), (None, true));
        rq.push(ts[0].clone(), 3);
        rq.push(ts[1].clone(), KERNEL_PRIORITY);
        rq.push(ts[2].clone(), 3);
        rq.push(ts[3].clone(), 0);
        rq.push(ts[4].clone(), 3);
        assert_eq!((rq.highest(), rq.ready_count()), (Some(KERNEL_PRIORITY), 5));
        let id = |t: Option<Arc<Thread>>| t.expect("a thread").id;
        assert_eq!(id(rq.pop_highest()), ts[1].id);
        // FIFO within a level; a thread can be taken from the middle.
        assert_eq!(id(rq.remove(&ts[2])), ts[2].id);
        assert!(rq.remove(&ts[2]).is_none());
        // Stealing skips a thread still on a core.
        ts[0].on_cpu.store(true, Ordering::Relaxed);
        assert_eq!(id(rq.steal_highest_not_on_cpu()), ts[4].id);
        assert!(
            rq.steal_highest_not_on_cpu()
                .is_some_and(|t| t.id == ts[3].id)
        );
        assert!(rq.steal_highest_not_on_cpu().is_none());
        ts[0].on_cpu.store(false, Ordering::Relaxed);
        // Only levels above the floor are taken.
        assert!(rq.steal_above(Some(3)).is_none());
        assert!(rq.steal_above(Some(2)).is_some_and(|t| t.id == ts[0].id));
        rq.push(ts[0].clone(), 3);
        assert_eq!((rq.highest(), rq.ready_count()), (Some(3), 1));
        assert_eq!(id(rq.pop_highest()), ts[0].id);
        assert_eq!((rq.highest(), rq.ready_count()), (None, 0));
        // A thread taken out can be queued again.
        rq.push(ts[0].clone(), 1);
        drop(rq);
        // The queue held references only while the threads were queued.
        assert!(ts.iter().all(|t| Arc::strong_count(t) == 1));
    });
}
