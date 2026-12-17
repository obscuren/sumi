//! Kernel heap: a fixed, eagerly mapped region of one or two 64 MiB extents, handed out by size-class slabs over a
//! buddy allocator, so that every allocation and free takes a bounded number of steps however
//! users fragment it (invariant L7).
//!
//! **Size classes.** A request whose size and alignment are both at most 2048 bytes is served
//! by the smallest of eight classes, 16, 32, 64, 128, 256, 512, 1024 and 2048 bytes, that holds
//! the larger of the two. A class carves 4 KiB slab pages into objects of its size, each
//! aligned to it. A slab page keeps its own list of free objects, linked through their first
//! two bytes, and a bump index for the objects never yet handed out (carved lazily: a new page
//! costs one step, not one per object). Every slab page and block has an owner, the kernel or
//! one job (see "Jobs"): the owner's pages of a class with a free object are on the owner's
//! doubly linked list of partial pages for that class; a page whose last object is freed goes
//! back to the buddy allocator at once. So an object's alloc and free are O(1).
//!
//! **Buddy allocator.** Larger requests, and the slab pages, come from a buddy allocator over
//! the region in pages: orders 0 to 14 (4 KiB to 64 MiB), each with a doubly linked free list
//! and a bitmap of the blocks on it, and a mask of the orders whose list is not empty (so the
//! smallest free block that fits is one bit scan away, never a search). A block is aligned to
//! its own size, which meets any alignment above 4096 bytes. An allocation splits at most 14
//! times; a free merges with its buddy at most 14 times. A 64 KiB request is an order-4 block,
//! exactly 64 KiB.
//!
//! **Steps.** Each list operation (a free block, a partial page, or a page's object) and each
//! split or merge counts one step of the interrupts-off budget (`sched::budget`, ktest builds).
//! An allocation or a free takes at most 31: a block taken off its list, 14 splits each putting
//! a half on a list, the new slab page put on its owner's class list and its object taken (and
//! a free the same way back); `HEAP_STEP_BUDGET` is 32. A page joining or leaving a job costs
//! no step: the job's lists are lists like the kernel's, and its page count and reference are
//! a counter each. `heap_steps_bounded_when_fragmented` checks the bound with 10 000 holes;
//! `heap_worst_case_steps_add_up` measures the whole worst case (31 and 31, from an order-14
//! block, for the kernel's page and for a job's).
//!
//! **Metadata.** All of it is static, outside the region: a side table indexed by page number
//! (list links, a slab page's counts, what a page is the start of), the list heads, the masks
//! and the bitmaps. So the region stays one order-14 block, and the allocator writes into a
//! freed block nothing but a slab object's link. The buddy free lists' links are in the side
//! table too, not inside the free blocks (a departure from the pre-flight ruling F2, accepted):
//! a stray write into a freed block cannot corrupt them.
//!
//! **Jobs.** A job pays for the heap it pins, in whole pages, and never for more than it pins.
//! What a system call allocates for a job is allocated inside a *charging scope*
//! ([`charging`]): the running thread's [`ChargeContext`] (in its `Thread`, like Linux's
//! `current->active_memcg`; it survives preemption) names the job, and the scope's objects
//! come from the job's own slab pages and blocks, never the kernel's or another job's. A page
//! records its owner in the side table, so a free finds it in O(1), wherever the object has
//! gone meanwhile (a message read by another job's process stays on its sender's page).
//!
//! - *Headroom.* A scope first charges its job, through the normal claim walk
//!   (`Job::heap_reserve`), the most pages its allocations can make the job hold: [`headroom`]
//!   summed over them (a whole page per object of a size class, the whole block for a larger
//!   one; the `*_HEADROOM` constants beside each object). `NoMemory` comes back before anything
//!   is built. A page that joins the job meanwhile is paid out of that charge; what is left is
//!   released as the scope ends. So a page is charged before it is taken.
//! - *Overrun.* A scope that takes more pages than its headroom is a kernel bug: the rest is
//!   charged anyway (forced past the cap), [`overruns`] counts it, and the scope drops what it
//!   built and fails with `NoMemory`. The test harness fails any test after which the count is
//!   not 0.
//! - *Release.* A page that goes back to the buddy allocator releases its job's charge for it,
//!   after the heap's lock is let go; only then does the job's page count drop. So at every
//!   instant the pages a job holds are at most its charge: a job within its cap pins at most its
//!   cap, and every job together at most the root's pool, whatever they free and keep.
//! - *Lifetime.* While a job holds any page, its pages hold one reference to it (taken as its
//!   first page joins), so a job whose handles are all closed lives, charged, until its last
//!   object is freed, wherever that object is. The last page's reference is handed to the
//!   deferred-work thread ([`release_later`], [`release_jobs`]), so a job's `Drop` (which
//!   takes its parent's lists lock and the accounts lock) never runs inside `dealloc`, which
//!   may be under any lock, its parent's lists lock included.
//! - *The kernel's own.* Allocations outside any scope (boot, kernel threads, the deferred-work
//!   thread, interrupt handlers, which [`ChargeContext::suspend`] clears, and [`for_kernel`],
//!   for what a scope adds to a structure the kernel keeps) are the kernel's, from its own
//!   pages; [`kernel_bytes`] counts them. A structure the kernel keeps for every job (the thread
//!   table) is paid for in bytes by the jobs that grow it (`sched::THREAD_TABLE_SHARE`). The
//!   kernel reserve (the heap the root job's pool leaves out, `job::KERNEL_HEAP_RESERVE`)
//!   covers what the kernel itself holds.
//!
//! A job's cost is page-granular: its first small object of a class takes a page, the next
//! ones in it nothing more. Its pages of a class are never more than its most objects of that
//! class alive at once, in [`block_size`] units, rounded up to whole pages (a new page is
//! taken only when every page it has of the class is full), so a bound built on per-object
//! block sizes holds within a page per class. `job_create` refuses a kernel-bytes cap below
//! `job::KERNEL_BYTES_MIN` (64 KiB).
//!
//! **Lock.** One `IrqSpinLock<Heap>`, the fair ticket lock: interrupts are off while a core
//! waits for it and while it holds it. A leaf of the lock order (L6): nothing is taken under it.
//! After letting it go, a free of a job's page takes the accounts lock (`job::ACCOUNTS`, to
//! release the charge) and, for a job's last page, [`RELEASES`]' lock (a leaf); a scope's
//! overrun takes the accounts lock too. Both are leaves, taken from under any lock a free can
//! happen under.
//! It is used from every context that allocates, the deferred-work thread included (never from
//! an interrupt handler: X7). Once a panic has begun it is only tried, never waited for (a
//! halted core may hold it, or a ticket for it): an allocation that cannot have it then fails
//! (null), and a free leaks its block. The panic path itself allocates nothing.

use alloc::sync::Arc;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use sumi_abi::Error;

#[cfg(target_arch = "x86_64")]
use x86_64::VirtAddr;
#[cfg(target_arch = "x86_64")]
use x86_64::structures::paging::PageTableFlags;

use crate::klog::kok;
#[cfg(target_arch = "x86_64")]
use crate::mm::{pmm, vmm};
use crate::object::job::Job;
use crate::sync::{IrqSpinGuard, IrqSpinLock};

pub const HEAP_START: u64 = 0xFFFF_E000_0000_0000;
// Grow the number of independent order-14 blocks, never the buddy
// depth. The worst-case allocation and free still take 31 steps.
const EXTENTS: usize = if cfg!(feature = "desktop-capacity") { 2 } else { 1 };
pub const HEAP_SIZE: u64 = (EXTENTS as u64) << 26;

/// A slab page, and the unit of the buddy allocator.
const PAGE: usize = 4096;
/// Pages in the region.
const PAGES: usize = HEAP_SIZE as usize / PAGE;
/// The highest buddy order: one block of `PAGE << TOP` bytes per extent.
const TOP: usize = 14;
const ORDERS: usize = TOP + 1;
/// The smallest size class; class `c` holds objects of `SMALLEST << c` bytes.
const SMALLEST: usize = 16;
const CLASSES: usize = 8;
/// The largest size class.
const LARGEST: usize = SMALLEST << (CLASSES - 1);

const _: () = assert!((PAGE << TOP) * EXTENTS == HEAP_SIZE as usize);
// Buddy blocks are aligned to their size as addresses only if the region is.
const _: () = assert!(HEAP_START.is_multiple_of(HEAP_SIZE));
// A page link (its number plus one) fits a `u16`, and so does a slab page's object count (at
// most 256).
const _: () = assert!(PAGES < u16::MAX as usize);

/// The first bit of each order's bitmap, and the bits in all (computed at compile time): order
/// k has one bit per block, `PAGES >> k`.
const BITMAP_STARTS: [usize; ORDERS + 1] = {
    let mut starts = [0; ORDERS + 1];
    let mut k = 0;
    while k < ORDERS {
        starts[k + 1] = starts[k] + (PAGES >> k);
        k += 1;
    }
    starts
};
const BITMAP_WORDS: usize = BITMAP_STARTS[ORDERS].div_ceil(64);

/// A page in a list: its number plus one; [`NONE`] is the end (so the zeroed table is valid).
type Link = u16;
const NONE: Link = 0;

fn link(page: usize) -> Link {
    page as Link + 1
}

/// What a page is the start of, for the checks on a free.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Kind {
    /// Free, inside a block, or not the start of anything.
    Other = 0,
    /// A slab page of a size class.
    Slab = 1,
    /// A block handed out whole (a request above 2048 bytes).
    Block = 2,
}

/// One page's entry in the side table.
#[derive(Clone, Copy)]
struct PageMeta {
    /// The page's neighbours in the list it is on: a free list (the first page of a free block)
    /// or its class's list of partial pages (a slab page).
    next: Link,
    prev: Link,
    /// A slab page's first free object, as its index plus one ([`NONE`]: none).
    free: u16,
    /// A slab page's objects handed out from its never-used tail so far.
    carved: u16,
    /// A slab page's objects in use.
    used: u16,
    kind: Kind,
    /// A slab page's class, or a block's order.
    class_or_order: u8,
    /// Whom a slab page or a block (its first page) belongs to: [`KERNEL`] or a job.
    owner: Owner,
}

impl PageMeta {
    const EMPTY: PageMeta = PageMeta {
        next: NONE,
        prev: NONE,
        free: NONE,
        carved: 0,
        used: 0,
        kind: Kind::Other,
        class_or_order: 0,
        owner: KERNEL,
    };
}

/// The list a page is on.
#[derive(Clone, Copy)]
enum List {
    /// The free blocks of a buddy order.
    Free(usize),
    /// An owner's partial slab pages of a size class.
    Partial(Owner, usize),
}

/// Whom a page belongs to: [`KERNEL`], or a job, as its address's offset into the region in
/// 8-byte units plus one (a `Job` is a heap object, aligned to 8).
type Owner = u32;
/// The kernel's own pages: allocations made outside any charging scope.
const KERNEL: Owner = 0;

/// The owner number of `job`.
fn owner_of(job: *const Job) -> Owner {
    let offset = (job as usize).wrapping_sub(HEAP_START as usize);
    assert!(
        offset < HEAP_SIZE as usize && offset.is_multiple_of(8),
        "heap: a job outside the heap"
    );
    (offset / 8) as Owner + 1
}

/// The job owner number `owner` (not [`KERNEL`]) stands for.
fn job_of(owner: Owner) -> *const Job {
    (HEAP_START as usize + (owner as usize - 1) * 8) as *const Job
}

/// A job's part of the heap's state, inside the `Job`: its own partial slab pages per class,
/// the pages it holds, and its place on the list of jobs whose references wait for the
/// deferred-work thread. The lists are the heap's, read and written only under its lock; the
/// job is alive whenever any of it is used (see "Jobs" in the module docs).
pub struct JobSlabs {
    partial: UnsafeCell<[Link; CLASSES]>,
    /// The pages it holds: raised under the heap's lock as pages join, lowered after the lock
    /// once their charge is released (so the count, and the reference it stands for, outlive
    /// that release).
    pages: AtomicUsize,
    /// References its pages gave up that the deferred-work thread has not dropped yet.
    pending: AtomicU32,
    /// The next job on [`RELEASES`], under its lock.
    next: UnsafeCell<*const Job>,
}

// SAFETY: every field but the atomics is read and written only under a lock: the heap's
// (`partial`) or `RELEASES`' (`next`).
unsafe impl Sync for JobSlabs {}
// SAFETY: as above; the pointer is only a list link.
unsafe impl Send for JobSlabs {}

impl JobSlabs {
    pub const fn new() -> JobSlabs {
        JobSlabs {
            partial: UnsafeCell::new([NONE; CLASSES]),
            pages: AtomicUsize::new(0),
            pending: AtomicU32::new(0),
            next: UnsafeCell::new(ptr::null()),
        }
    }
}

/// Where a request is served.
enum Fit {
    /// An object of a size class.
    Class(usize),
    /// A block of a buddy order.
    Order(usize),
}

/// Where `layout` is served: the class of the larger of its size and alignment, or the order
/// whose blocks hold its size and are aligned to its alignment; `None` above order 14.
const fn fit(layout: Layout) -> Option<Fit> {
    let need = if layout.size() > layout.align() {
        layout.size()
    } else {
        layout.align()
    };
    if need <= LARGEST {
        let need = if need < SMALLEST { SMALLEST } else { need };
        let class = need.next_power_of_two().trailing_zeros() - SMALLEST.trailing_zeros();
        return Some(Fit::Class(class as usize));
    }
    // A block of 2^k pages is aligned to 2^k pages, so `align / PAGE` pages (a power of two)
    // meet an alignment above a page.
    let pages = layout.size().div_ceil(PAGE);
    let pages = if pages > layout.align() / PAGE {
        pages
    } else {
        layout.align() / PAGE
    };
    match pages.checked_next_power_of_two() {
        Some(blocks) if blocks.trailing_zeros() as usize <= TOP => {
            Some(Fit::Order(blocks.trailing_zeros() as usize))
        }
        _ => None,
    }
}

/// The most heap an allocation of `layout` can make its job hold: a whole new slab page for
/// an object of a size class (4096 bytes, whatever the class), or its whole buddy block. A
/// job holds whole pages (see "Jobs" in the module docs), so this, not the bytes asked for,
/// is what a scope must have room for. 0 for an empty layout (nothing is allocated); a request
/// the heap can never serve (above 64 MiB) counts as `u64::MAX`, which no cap admits.
pub const fn headroom(layout: Layout) -> u64 {
    if layout.size() == 0 {
        return 0;
    }
    match fit(layout) {
        Some(Fit::Class(_)) => PAGE as u64,
        Some(Fit::Order(order)) => (PAGE << order) as u64,
        None => u64::MAX,
    }
}

/// [`headroom`] of `size` bytes aligned to `align` (a power of two).
const fn headroom_of(size: usize, align: usize) -> u64 {
    match Layout::from_size_align(size, align) {
        Ok(layout) => headroom(layout),
        // Larger than any allocation can be: it fails anyway.
        Err(_) => u64::MAX,
    }
}

/// The headroom of a `Box<T>`: also of a linked-list node, whose `T` is the node. At most a
/// page (asserted; a compile error where it is evaluated in a constant, as every caller does):
/// a fixed-size kernel object a user call creates never needs a block above a page, which a
/// fragmented heap may not have.
pub const fn box_headroom<T>() -> u64 {
    one_page(headroom_of(size_of::<T>(), align_of::<T>()))
}

/// `headroom`, asserted to be at most a page.
const fn one_page(headroom: u64) -> u64 {
    assert!(
        headroom <= PAGE as u64,
        "heap: a fixed-size kernel object above a page"
    );
    headroom
}

/// The size and alignment of an `Arc<T>`'s block: its two counts and the `T` (`ArcInner`,
/// `repr(C)`).
const fn arc_layout<T>() -> (usize, usize) {
    let align = if align_of::<T>() > align_of::<usize>() {
        align_of::<T>()
    } else {
        align_of::<usize>()
    };
    let data = (2 * size_of::<usize>()).next_multiple_of(align_of::<T>());
    ((data + size_of::<T>()).next_multiple_of(align), align)
}

/// The headroom of an `Arc<T>`: its two counts and the `T` in one block. At most a page, as
/// for [`box_headroom`].
pub const fn arc_headroom<T>() -> u64 {
    let (size, align) = arc_layout::<T>();
    one_page(headroom_of(size, align))
}

/// The bytes an allocation of `layout` takes of its page or block: its class's size, or its
/// whole block. A job's slab pages of a class are never more than its most objects of that
/// class alive at once, in these bytes, rounded up to whole pages: a new page is taken only
/// when every page it has of the class is full. So what a job holds is bounded by its peak
/// use in these units, plus at most a page per class (bounds built on per-object costs, such
/// as `KERNEL_BYTES_PER_HANDLE_MAX`, use them).
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
pub const fn block_size(layout: Layout) -> u64 {
    if layout.size() == 0 {
        return 0;
    }
    match fit(layout) {
        Some(Fit::Class(class)) => (SMALLEST << class) as u64,
        Some(Fit::Order(order)) => (PAGE << order) as u64,
        None => u64::MAX,
    }
}

/// [`block_size`] of an `Arc<T>`.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
pub const fn arc_block<T>() -> u64 {
    let (size, align) = arc_layout::<T>();
    match Layout::from_size_align(size, align) {
        Ok(layout) => block_size(layout),
        Err(_) => u64::MAX,
    }
}

/// The headroom of a buffer of `n` `T`s (a `Vec<T>` or `String` of exactly that capacity).
pub const fn array_headroom<T>(n: usize) -> u64 {
    match size_of::<T>().checked_mul(n) {
        Some(size) => headroom_of(size, align_of::<T>()),
        None => u64::MAX,
    }
}

/// Counts one step of the interrupts-off budget (ktest builds; nothing otherwise).
#[inline(always)]
fn step() {
    #[cfg(feature = "ktest")]
    crate::sched::budget::step();
}

/// The allocator's state: see the module docs. All zeroes is valid (an empty heap, which
/// refuses every request), so the static sits in `.bss`.
struct Heap {
    /// The region's first address (0 until [`init`]).
    base: usize,
    meta: [PageMeta; PAGES],
    /// The first page of each order's first free block.
    free_heads: [Link; ORDERS],
    /// Bit k: order k's free list is not empty.
    nonempty: u16,
    /// Per order, one bit per block: set while it is on its free list.
    bitmap: [u64; BITMAP_WORDS],
    /// The first partial page of each class, of the kernel's own pages.
    partial: [Link; CLASSES],
    /// Pages in free blocks.
    free_pages: usize,
    /// Pages the kernel holds (slab pages and blocks of its own), and the most it has held.
    kernel_pages: usize,
    kernel_peak: usize,
}

impl Heap {
    const fn new() -> Heap {
        Heap {
            base: 0,
            meta: [PageMeta::EMPTY; PAGES],
            free_heads: [NONE; ORDERS],
            nonempty: 0,
            bitmap: [0; BITMAP_WORDS],
            partial: [NONE; CLASSES],
            free_pages: 0,
            kernel_pages: 0,
            kernel_peak: 0,
        }
    }

    fn head(&mut self, list: List) -> &mut Link {
        match list {
            List::Free(order) => &mut self.free_heads[order],
            List::Partial(KERNEL, class) => &mut self.partial[class],
            // SAFETY: a job's lists are used only while it is alive (its pages, or the scope
            // allocating for it, hold it) and under the heap's lock, which `&mut self` is.
            List::Partial(owner, class) => unsafe {
                &mut (*(*job_of(owner)).slabs.partial.get())[class]
            },
        }
    }

    /// `pages` more pages for `owner`. A job's first page takes a reference to it, which its
    /// pages hold until the last of them goes ([`leave`]). No step: no list.
    fn join(&mut self, owner: Owner, pages: usize) {
        if owner == KERNEL {
            self.kernel_pages += pages;
            self.kernel_peak = self.kernel_peak.max(self.kernel_pages);
            return;
        }
        let job = job_of(owner);
        // SAFETY: the job is alive: the scope allocating for it holds it.
        if unsafe { &*job }
            .slabs
            .pages
            .fetch_add(pages, Ordering::AcqRel)
            == 0
        {
            // SAFETY: `job` is the data pointer of a live `Arc<Job>` (`owner_of` was given
            // `Arc::as_ptr`), held by the scope; the reference taken is given back by
            // `release_jobs` once the pages are gone.
            unsafe { Arc::increment_strong_count(job) };
        }
    }

    /// Puts `page` at the front of `list`. One step.
    fn push(&mut self, list: List, page: usize) {
        step();
        let head = *self.head(list);
        self.meta[page].prev = NONE;
        self.meta[page].next = head;
        if head != NONE {
            self.meta[usize::from(head) - 1].prev = link(page);
        }
        *self.head(list) = link(page);
    }

    /// Takes `page`, which is on `list`, off it. One step.
    fn unlink(&mut self, list: List, page: usize) {
        step();
        let PageMeta { prev, next, .. } = self.meta[page];
        if prev == NONE {
            *self.head(list) = next;
        } else {
            self.meta[usize::from(prev) - 1].next = next;
        }
        if next != NONE {
            self.meta[usize::from(next) - 1].prev = prev;
        }
        self.meta[page].prev = NONE;
        self.meta[page].next = NONE;
    }

    /// The bitmap word and bit of the order-`order` block starting at `page`.
    fn bit(order: usize, page: usize) -> (usize, u64) {
        let bit = BITMAP_STARTS[order] + (page >> order);
        (bit / 64, 1 << (bit % 64))
    }

    /// Whether the order-`order` block starting at `page` is on its free list.
    fn is_free(&self, order: usize, page: usize) -> bool {
        let (word, mask) = Self::bit(order, page);
        self.bitmap[word] & mask != 0
    }

    /// Puts the order-`order` block starting at `page` on its free list. One step.
    fn push_free(&mut self, order: usize, page: usize) {
        self.push(List::Free(order), page);
        let (word, mask) = Self::bit(order, page);
        self.bitmap[word] |= mask;
        self.nonempty |= 1 << order;
    }

    /// Takes the free order-`order` block starting at `page` off its free list. One step.
    fn unlink_free(&mut self, order: usize, page: usize) {
        self.unlink(List::Free(order), page);
        let (word, mask) = Self::bit(order, page);
        self.bitmap[word] &= !mask;
        if self.free_heads[order] == NONE {
            self.nonempty &= !(1 << order);
        }
    }

    /// Takes a block of `order`: the first block of the smallest order at or above it that has
    /// one, split down to `order`, each upper half put on its free list. Its first page, or
    /// `None` if no block that large is free. At most `1 + 2 * 14` steps.
    fn take_pages(&mut self, order: usize) -> Option<usize> {
        let have = self.nonempty & (u16::MAX << order);
        if have == 0 {
            return None;
        }
        let mut have = have.trailing_zeros() as usize;
        let page = usize::from(self.free_heads[have]) - 1;
        self.unlink_free(have, page);
        while have > order {
            // A split: the upper half goes on the free list of the order below.
            step();
            have -= 1;
            self.push_free(have, page + (1 << have));
        }
        self.free_pages -= 1 << order;
        Some(page)
    }

    /// Gives back the order-`order` block starting at `page`, merged with its buddy as long as
    /// that is free too. At most `2 * 14 + 1` steps.
    fn give_pages(&mut self, mut page: usize, mut order: usize) {
        self.free_pages += 1 << order;
        while order < TOP {
            let buddy = page ^ (1 << order);
            if !self.is_free(order, buddy) {
                break;
            }
            // A merge: the buddy leaves its list, and the pair is one block of the next order.
            step();
            self.unlink_free(order, buddy);
            page &= !(1 << order);
            order += 1;
        }
        self.push_free(order, page);
    }

    /// The address of `page`.
    fn address(&self, page: usize) -> usize {
        self.base + page * PAGE
    }

    /// An object of `class` for `owner`: from the owner's first partial page of the class,
    /// else from a new slab page, which joins the owner. The object, and the pages that joined
    /// (0 or 1). At most `1 + 2 * 14 + 2` steps (a new page split off an order-14 block).
    fn alloc_object(&mut self, class: usize, owner: Owner) -> (*mut u8, usize) {
        let size = SMALLEST << class;
        let per_page = (PAGE / size) as u16;
        let list = List::Partial(owner, class);
        let (page, joined) = match *self.head(list) {
            NONE => {
                let Some(page) = self.take_pages(0) else {
                    return (ptr::null_mut(), 0);
                };
                self.meta[page] = PageMeta {
                    kind: Kind::Slab,
                    class_or_order: class as u8,
                    owner,
                    ..PageMeta::EMPTY
                };
                self.push(list, page);
                (page, 1)
            }
            head => (usize::from(head) - 1, 0),
        };
        // Taking the object off the page's free list (or its never-used tail).
        step();
        let page_address = self.address(page);
        let m = &mut self.meta[page];
        let index = if m.free != NONE {
            let index = usize::from(m.free) - 1;
            // SAFETY: a free object of this page: in the mapped region, owned by the heap,
            // aligned to its size (at least 16), and its first two bytes hold its link.
            m.free = unsafe { ((page_address + index * size) as *const u16).read() };
            // A link names an object carved already, or none: anything else is a write into a
            // freed object, or a double free that linked an object to itself.
            assert!(
                m.free <= m.carved && m.free != link(index),
                "heap: a free object's link is corrupt"
            );
            index
        } else {
            m.carved += 1;
            usize::from(m.carved) - 1
        };
        m.used += 1;
        if m.used == per_page {
            self.unlink(list, page);
        }
        if joined > 0 {
            self.join(owner, joined);
        }
        ((page_address + index * size) as *mut u8, joined)
    }

    /// Frees the object at `offset` (from the region's start) of `class`: its page's owner,
    /// and the pages that left it (1 if it was the page's last object, which goes back to the
    /// buddy allocator; else 0). At most `2 + 2 * 14 + 1` steps (the page's last object,
    /// merged up to order 14).
    ///
    /// # Safety
    ///
    /// The object was handed out by [`alloc_object`](Heap::alloc_object) of `class`, and is
    /// not used again.
    unsafe fn free_object(&mut self, offset: usize, class: usize) -> (Owner, usize) {
        let size = SMALLEST << class;
        let per_page = (PAGE / size) as u16;
        let page = offset / PAGE;
        let index = (offset % PAGE) / size;
        let m = self.meta[page];
        assert!(
            m.kind == Kind::Slab
                && usize::from(m.class_or_order) == class
                && offset.is_multiple_of(size)
                && m.used > 0
                && index < usize::from(m.carved),
            "heap: free of {size} bytes at offset {offset:#x}, not an object of that class in use"
        );
        // The cheapest double free to see: the object is its page's first free one already.
        assert!(
            m.free != link(index),
            "heap: double free of {size} bytes at offset {offset:#x}"
        );
        let list = List::Partial(m.owner, class);
        // Putting the object on the page's free list.
        step();
        // SAFETY: the object is the caller's to give back (in the region, aligned to 16): its
        // first two bytes become its link.
        unsafe { ((self.base + offset) as *mut u16).write(m.free) };
        let m = &mut self.meta[page];
        m.free = link(index);
        let was_full = m.used == per_page;
        m.used -= 1;
        let owner = m.owner;
        if m.used == 0 {
            if !was_full {
                self.unlink(list, page);
            }
            self.meta[page] = PageMeta::EMPTY;
            self.give_pages(page, 0);
            (owner, 1)
        } else {
            if was_full {
                self.push(list, page);
            }
            (owner, 0)
        }
    }

    /// Allocates `layout` for `owner` (null if it cannot be served), and the pages that joined
    /// the owner for it.
    fn alloc(&mut self, layout: Layout, owner: Owner) -> (*mut u8, usize) {
        match fit(layout) {
            Some(Fit::Class(class)) => self.alloc_object(class, owner),
            Some(Fit::Order(order)) => match self.take_pages(order) {
                Some(page) => {
                    self.meta[page] = PageMeta {
                        kind: Kind::Block,
                        class_or_order: order as u8,
                        owner,
                        ..PageMeta::EMPTY
                    };
                    self.join(owner, 1 << order);
                    (self.address(page) as *mut u8, 1 << order)
                }
                None => (ptr::null_mut(), 0),
            },
            None => (ptr::null_mut(), 0),
        }
    }

    /// Frees `ptr`, allocated by [`alloc`](Heap::alloc) with `layout` (asserted where it costs
    /// nothing: in the region, of the class or order that layout gives, in use). Its owner and
    /// the pages that went back to the buddy allocator; a job's count of them is the caller's
    /// to lower ([`leave`]), after their charge is released.
    ///
    /// # Safety
    ///
    /// `ptr` was handed out by [`alloc`](Heap::alloc) with `layout`, and is not used again.
    unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout) -> (Owner, usize) {
        let offset = ptr.addr().wrapping_sub(self.base);
        assert!(
            offset < PAGES * PAGE,
            "heap: free of {ptr:p}, outside the heap"
        );
        let (owner, left) = match fit(layout) {
            // SAFETY: by the caller's contract, an object of that class, never used again.
            Some(Fit::Class(class)) => unsafe { self.free_object(offset, class) },
            Some(Fit::Order(order)) => {
                let page = offset / PAGE;
                let m = self.meta[page];
                assert!(
                    m.kind == Kind::Block
                        && usize::from(m.class_or_order) == order
                        && offset.is_multiple_of(PAGE),
                    "heap: free of {ptr:p}, not an order-{order} block in use"
                );
                self.meta[page] = PageMeta::EMPTY;
                self.give_pages(page, order);
                (m.owner, 1 << order)
            }
            None => panic!("heap: free of {ptr:p} with a layout no allocation has"),
        };
        if owner == KERNEL {
            self.kernel_pages -= left;
        }
        (owner, left)
    }
}

/// `pages` fewer pages for `job`, after their charge is released: if they were its last, the
/// reference its pages held goes to the deferred-work thread ([`release_later`]). Until this
/// count drops, the pages leaving still hold `job`, so the release before it is safe however
/// the other cores free its other pages meanwhile; a page that joins after the count reached 0
/// takes a reference of its own (its scope holds `job`). Constant work.
fn leave(job: &Job, pages: usize) {
    if job.slabs.pages.fetch_sub(pages, Ordering::AcqRel) == pages {
        release_later(job);
    }
}

/// The kernel heap.
static HEAP: IrqSpinLock<Heap> = IrqSpinLock::new(Heap::new());

/// The heap's lock: waited for, or once a panic has begun only tried (see the module docs).
fn lock_heap(panicking: bool) -> Option<IrqSpinGuard<'static, Heap>> {
    if panicking {
        HEAP.try_lock()
    } else {
        Some(HEAP.lock())
    }
}

/// A thread's charging scope: the job its allocations are for, and the headroom left of the
/// scope's charge (see "Jobs" in the module docs). Each thread has one (`Thread::charging`),
/// read and written only by the thread itself and by the interrupts that preempt it on its
/// core ([`ChargeContext::suspend`]), so relaxed atomics suffice.
pub struct ChargeContext {
    job: AtomicPtr<Job>,
    headroom: AtomicU64,
    overrun: AtomicBool,
}

/// A [`ChargeContext`]'s contents, set aside while an inner scope or an interrupt runs.
#[derive(Clone, Copy)]
pub struct Saved {
    job: *mut Job,
    headroom: u64,
    overrun: bool,
}

impl ChargeContext {
    pub const fn new() -> ChargeContext {
        ChargeContext {
            job: AtomicPtr::new(ptr::null_mut()),
            headroom: AtomicU64::new(0),
            overrun: AtomicBool::new(false),
        }
    }

    /// Sets the context to `next`, returning what it held.
    fn swap(&self, next: Saved) -> Saved {
        Saved {
            job: self.job.swap(next.job, Ordering::Relaxed),
            headroom: self.headroom.swap(next.headroom, Ordering::Relaxed),
            overrun: self.overrun.swap(next.overrun, Ordering::Relaxed),
        }
    }

    /// Clears the context for an interrupt handler, whose allocations are the kernel's, and
    /// returns what it held for [`resume`](ChargeContext::resume).
    pub fn suspend(&self) -> Saved {
        self.swap(Saved {
            job: ptr::null_mut(),
            headroom: 0,
            overrun: false,
        })
    }

    /// Puts back what [`suspend`](ChargeContext::suspend) took.
    pub fn resume(&self, saved: Saved) {
        self.swap(saved);
    }

    /// The job allocations are for now, if any.
    fn job(&self) -> *const Job {
        self.job.load(Ordering::Relaxed)
    }

    /// Pays `bytes` of pages that joined `job` out of the headroom. A scope that needs more
    /// than it set aside is a kernel bug: the rest is charged anyway, the overrun counted, and
    /// the scope fails once it ends.
    fn draw(&self, bytes: u64, job: *const Job) {
        let have = self.headroom.load(Ordering::Relaxed);
        if have >= bytes {
            self.headroom.store(have - bytes, Ordering::Relaxed);
            return;
        }
        self.headroom.store(0, Ordering::Relaxed);
        self.overrun.store(true, Ordering::Relaxed);
        OVERRUNS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the scope allocating for `job` holds it.
        unsafe { &*job }.heap_force(bytes - have);
    }
}

/// Scopes that needed more pages than their headroom (a kernel bug; 0 in a correct kernel).
static OVERRUNS: AtomicU64 = AtomicU64::new(0);

/// How many charging scopes have outrun their headroom since boot: kernel bugs, each failed
/// with `NoMemory` (see "Jobs" in the module docs).
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
pub fn overruns() -> u64 {
    OVERRUNS.load(Ordering::Relaxed)
}

/// Runs `build` with the running thread's allocations charged to `job`: the scope. First
/// charges `job` its `headroom`, the most heap `build` can make it hold (the sum of
/// [`headroom`] over what it allocates), through the claim walk: `NoMemory`, before anything
/// is built, if that does not fit. The pages that join `job` meanwhile are paid out of it,
/// and what is left is released at the end. Scopes nest (the inner one's job is charged
/// until it ends); a scope that outruns its headroom (a kernel bug, counted by [`overruns`])
/// drops what `build` returned and fails with `NoMemory`. Thread context only.
pub fn charging<R>(job: &Arc<Job>, headroom: u64, build: impl FnOnce() -> R) -> Result<R, Error> {
    scope(job, headroom, None, build)
}

/// [`charging`] for a job that may have been killed: `killed` if `job` or an ancestor has
/// been, checked after the headroom is charged (as `Job::charge_live` does).
pub fn charging_live<R>(
    job: &Arc<Job>,
    headroom: u64,
    killed: Error,
    build: impl FnOnce() -> R,
) -> Result<R, Error> {
    scope(job, headroom, Some(killed), build)
}

fn scope<R>(
    job: &Arc<Job>,
    headroom: u64,
    killed: Option<Error>,
    build: impl FnOnce() -> R,
) -> Result<R, Error> {
    job.heap_reserve(headroom)?;
    if let Some(killed) = killed
        && job.is_killed()
    {
        job.heap_release(headroom);
        return Err(killed);
    }
    let context = crate::sched::charge_context().expect("heap: a charging scope outside a thread");
    let outer = context.swap(Saved {
        job: Arc::as_ptr(job).cast_mut(),
        headroom,
        overrun: false,
    });
    let built = build();
    let ours = context.swap(outer);
    job.heap_release(ours.headroom);
    if ours.overrun {
        drop(built);
        return Err(Error::NoMemory);
    }
    Ok(built)
}

/// Runs `f` with the running thread's allocations the kernel's, inside a charging scope too:
/// for what a scope's work adds to a structure the kernel keeps beyond the object it builds
/// (a global list's growth), which no job should hold.
pub fn for_kernel<R>(f: impl FnOnce() -> R) -> R {
    let Some(context) = crate::sched::charge_context() else {
        return f();
    };
    let saved = context.suspend();
    let r = f();
    context.resume(saved);
    r
}

/// Jobs whose pages gave up their reference, for the deferred-work thread.
struct Releases {
    head: *const Job,
}

// SAFETY: the pointer is a list link, used only under the lock.
unsafe impl Send for Releases {}

/// The jobs waiting for [`release_jobs`]: a leaf lock, taken from `dealloc` after the heap's.
static RELEASES: IrqSpinLock<Releases> = IrqSpinLock::new(Releases { head: ptr::null() });

/// Hands the reference `job`'s last page gave up to the deferred-work thread, so that the
/// job's `Drop` never runs inside `dealloc` (which may be under any lock). Constant work.
fn release_later(job: &Job) {
    // AcqRel: the count is the hand-over; only the first of a batch lists the job.
    if job.slabs.pending.fetch_add(1, Ordering::AcqRel) == 0 {
        let mut list = RELEASES.lock();
        // SAFETY: `next` is used only under `RELEASES`' lock, held.
        unsafe { *job.slabs.next.get() = list.head };
        list.head = job;
    }
    crate::sched::deferred::kick_release();
}

/// Jobs taken off [`RELEASES`] whose references are being dropped (ktest builds settle on it).
static RELEASING: AtomicUsize = AtomicUsize::new(0);

/// Drops the references jobs' last pages gave up (the deferred-work thread, or a test settling
/// them): possibly a job's last, so its `Drop` runs here, in thread context with no lock held.
pub fn release_jobs() {
    loop {
        let job = {
            let mut list = RELEASES.lock();
            let job = list.head;
            if job.is_null() {
                return;
            }
            // SAFETY: a listed job is alive (it holds the references counted in `pending`);
            // `next` is used only under the lock, held.
            list.head = unsafe { *(*job).slabs.next.get() };
            RELEASING.fetch_add(1, Ordering::SeqCst);
            job
        };
        // SAFETY: as above. A page that gives up another reference from now on lists the
        // job again.
        let n = unsafe { &*job }.slabs.pending.swap(0, Ordering::AcqRel);
        for _ in 0..n {
            // SAFETY: each counted reference was taken by `Heap::join` and is dropped once.
            unsafe { Arc::decrement_strong_count(job) };
        }
        RELEASING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Returns once every reference a job's last page gave up has been dropped, by this thread or
/// by the deferred-work thread (ktest builds): what a test checks after freeing a job's last
/// object. Panics after [`SETTLE_NS`].
#[cfg(feature = "ktest")]
pub fn settle_releases() {
    let start = crate::time::nanos_since_boot();
    loop {
        release_jobs();
        let idle = {
            let list = RELEASES.lock();
            list.head.is_null() && RELEASING.load(Ordering::SeqCst) == 0
        };
        if idle {
            return;
        }
        assert!(
            crate::time::nanos_since_boot() - start < SETTLE_NS,
            "heap: job releases still pending after {SETTLE_NS} ns"
        );
        crate::sched::yield_now();
    }
}

/// How long [`settle_releases`] waits: a release is a few list steps and a drop, so anything
/// near this is a release lost or stuck.
#[cfg(feature = "ktest")]
const SETTLE_NS: u64 = 5_000_000_000;

/// The global allocator: [`HEAP`] under its lock, for the running thread's charging scope's
/// job if it is in one, else for the kernel.
struct KernelHeap;

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap;

// SAFETY: `Heap::alloc` hands out blocks of at least the layout's size, aligned to it (a class
// at least as large as both, or a block aligned to its size, which is at least both), each
// in the mapped region and handed out once until freed; the lock makes it one caller at a
// time. A panic's untaken lock returns null, as out of memory does.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let panicking = crate::panic::in_progress();
        let context = if panicking {
            None
        } else {
            crate::sched::charge_context()
        };
        let job = context.map_or(ptr::null(), ChargeContext::job);
        let owner = if job.is_null() { KERNEL } else { owner_of(job) };
        let Some(mut heap) = lock_heap(panicking) else {
            return ptr::null_mut();
        };
        let (p, joined) = heap.alloc(layout, owner);
        drop(heap);
        if let Some(context) = context
            && joined > 0
            && owner != KERNEL
        {
            context.draw((joined * PAGE) as u64, job);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let panicking = crate::panic::in_progress();
        // In a panic, a block whose free cannot have the lock is leaked.
        let Some(mut heap) = lock_heap(panicking) else {
            return;
        };
        // SAFETY: forwarded under the caller's `GlobalAlloc::dealloc` contract.
        let (owner, left) = unsafe { heap.dealloc(ptr, layout) };
        drop(heap);
        if owner == KERNEL || left == 0 || panicking {
            return;
        }
        // SAFETY: the job is alive: its count still has the pages that left, and they hold a
        // reference until `leave` lowers it, after the release.
        let job = unsafe { &*job_of(owner) };
        job.heap_release((left * PAGE) as u64);
        leave(job, left);
    }
}

/// The pages the kernel holds now and the most it has held since boot, in bytes: what it
/// allocated outside any charging scope, which the kernel reserve must cover.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
pub fn kernel_bytes() -> (usize, usize) {
    let heap = HEAP.lock();
    (heap.kernel_pages * PAGE, heap.kernel_peak * PAGE)
}

/// Starts [`kernel_bytes`]' peak again from what the kernel holds now (ktest builds: the
/// harness measures each test's own).
#[cfg(feature = "ktest")]
pub fn reset_kernel_peak() {
    let mut heap = HEAP.lock();
    heap.kernel_peak = heap.kernel_pages;
}

/// The heap `job` holds, in bytes: its slab pages and blocks. At rest (no scope of its open)
/// its `kernel_bytes` claim is exactly this plus what it was charged for kernel structures
/// shared by every job (a thread's share of the thread table).
pub fn held(job: &Job) -> u64 {
    (job.slabs.pages.load(Ordering::Acquire) * PAGE) as u64
}

/// A slab page, and the unit a job holds the heap in.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
pub const PAGE_BYTES: u64 = PAGE as u64;

/// Maps the whole heap region and hands it to the allocator as one order-14 block.
#[cfg(target_arch = "x86_64")]
fn map_heap() {
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    {
        let mut k = vmm::kernel().lock();
        for off in (0..HEAP_SIZE).step_by(PAGE) {
            let frame = pmm::alloc_frame().expect("heap: out of frames");
            k.map(VirtAddr::new(HEAP_START + off), frame, flags)
                .expect("heap: mapping failed");
        }
    }
}

pub fn init() {
    #[cfg(target_arch = "x86_64")]
    map_heap();
    #[cfg(target_arch = "aarch64")]
    // SAFETY: the bootstrap CPU initializes the heap before AP startup.
    unsafe {
        crate::arch::paging::map_heap()
    };
    {
        let mut heap = HEAP.lock();
        assert_eq!(heap.base, 0, "heap: init called twice");
        heap.base = HEAP_START as usize;
        for extent in 0..EXTENTS {
            heap.give_pages(extent << TOP, TOP);
        }
    }
    kok!(tag: "heap", "{} MiB at {:#x}", HEAP_SIZE >> 20, HEAP_START);
}

/// Bytes in free pages (ktest builds): the free objects of partial slab pages are not counted.
#[cfg(feature = "ktest")]
pub fn free_bytes() -> usize {
    HEAP.lock().free_pages * PAGE
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::alloc::{alloc, dealloc};
    use alloc::boxed::Box;
    use alloc::vec::Vec;
    use core::alloc::Layout;
    use core::hint::black_box;
    use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use alloc::sync::Arc;

    use super::{
        HEAP, HEAP_SIZE, Heap, KERNEL, PAGE, PAGE_BYTES, TOP, charging, free_bytes, headroom, held,
        held as held_bytes, leave, lock_heap, overruns, owner_of, settle_releases,
    };
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::object::job::Job;
    use crate::sched::budget::{self, HEAP_STEP_BUDGET};
    use crate::time;

    ktest!(heap_box_and_vec, {
        // Through `black_box`, so the compiler keeps the allocations (see [`take`]).
        let b = black_box(Box::new(0x1234_5678u64));
        assert_eq!(*b, 0x1234_5678);
        let v: Vec<u32> = black_box((0..10_000).collect());
        assert_eq!(v.len(), 10_000);
        assert_eq!(v.iter().map(|&x| x as u64).sum::<u64>(), 49_995_000);
    });

    /// A seeded xorshift generator: the same blocks every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        /// A number in `lo..=hi`.
        fn within(&mut self, lo: u64, hi: u64) -> usize {
            (lo + self.next() % (hi - lo + 1)) as usize
        }

        /// A block size as a user's kernel objects make them: 15 in 16 from 8 to 256 bytes,
        /// 1 in 16 from 2049 to 9000 (pre-flight F1: 20 000 of them stay under 16 MiB).
        fn size(&mut self) -> usize {
            if self.next().is_multiple_of(16) {
                self.within(2049, 9000)
            } else {
                self.within(8, 256)
            }
        }
    }

    /// Allocates `l` from the kernel heap, through `black_box`: the compiler may treat the
    /// global allocator's allocations as removable, drop one whose pointer is only compared,
    /// and assume it succeeded.
    fn take(l: Layout) -> *mut u8 {
        assert!(l.size() > 0);
        // SAFETY: a non-zero size.
        black_box(unsafe { alloc(black_box(l)) })
    }

    /// Frees `p`, from [`take`] with `l`.
    ///
    /// # Safety
    ///
    /// As `dealloc`'s: `p` came from `take(l)` and is not used again.
    unsafe fn give(p: *mut u8, l: Layout) {
        // SAFETY: the caller's contract.
        unsafe { dealloc(black_box(p), l) }
    }

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, 8).expect("a layout")
    }

    /// Allocates `n` blocks of [`Rng::size`]; the blocks and the bytes asked for.
    fn allocate(rng: &mut Rng, n: usize) -> (Vec<(*mut u8, Layout)>, usize) {
        let mut blocks = Vec::with_capacity(n);
        let mut total = 0;
        for _ in 0..n {
            let l = layout(rng.size());
            let p = take(l);
            assert!(!p.is_null(), "out of heap after {} blocks", blocks.len());
            total += l.size();
            blocks.push((p, l));
        }
        (blocks, total)
    }

    /// Frees `blocks[i]` for each `i` in `which`.
    fn free(blocks: &[(*mut u8, Layout)], which: impl Iterator<Item = usize>) {
        for i in which {
            let (p, l) = blocks[i];
            // SAFETY: allocated by `allocate` with this layout, freed once.
            unsafe { give(p, l) };
        }
    }

    /// The fewest TSC ticks 1000 48-byte allocs and frees took, best of 5 batches, each with
    /// interrupts off.
    fn ticks_per_1000_pairs() -> u64 {
        let l = layout(48);
        (0..5)
            .map(|_| {
                let (ticks, _) = budget::measure(|| {
                    let start = time::rdtsc();
                    for _ in 0..1000 {
                        let p = take(l);
                        assert!(!p.is_null());
                        // SAFETY: taken just above with this layout.
                        unsafe { give(p, l) };
                    }
                    time::rdtsc() - start
                });
                ticks
            })
            .min()
            .unwrap_or(0)
    }

    ktest!(heap_steps_bounded_when_fragmented, {
        // Review Focus 5: a user fragments the heap on purpose (many charged objects of mixed
        // sizes, every other one freed, in a scattered order). Every alloc and free must stay
        // within `HEAP_STEP_BUDGET` steps however many holes there are.
        const BLOCKS: usize = 20_000;
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        // The scattered order in which the odd blocks are freed (Fisher-Yates).
        let mut odd: Vec<usize> = (0..BLOCKS / 2).map(|i| 2 * i + 1).collect();
        for i in (1..odd.len()).rev() {
            odd.swap(i, rng.within(0, i as u64));
        }
        let before = free_bytes();
        let (blocks, total) = allocate(&mut rng, BLOCKS);
        assert!(total < 16 << 20, "{total} bytes asked for (pre-flight F1)");
        free(&blocks, odd.iter().copied());

        // (a) Steps of single operations among 10 000 holes.
        let (mut most, mut least) = (0, u64::MAX);
        for _ in 0..1000 {
            let l = layout(rng.size());
            let (p, a) = budget::measure(|| take(l));
            assert!(!p.is_null());
            // SAFETY: `p` holds at least one byte.
            unsafe { p.write(0xa5) };
            // SAFETY: allocated just above with this layout.
            let ((), f) = budget::measure(|| unsafe { give(p, l) });
            most = most.max(a).max(f);
            least = least.min(a).min(f);
        }

        // (b) Time, for information only (pre-flight F3 amended: TCG is too noisy to assert
        // on): 48-byte pairs among 10 000 holes, then among 16 made the same way.
        let fragmented = ticks_per_1000_pairs();
        free(&blocks, (0..BLOCKS).step_by(2));
        drop(blocks);
        let (few, _) = allocate(&mut rng, 32);
        free(&few, (1..32).step_by(2));
        let fresh = ticks_per_1000_pairs();
        free(&few, (0..32).step_by(2));
        drop(few);
        let after = free_bytes();
        drop(odd);

        kinfo!(tag: "heap", "{BLOCKS} blocks ({} KiB), every other freed: at most {most} steps per alloc or free (budget {HEAP_STEP_BUDGET}), at least {least}; 1000 48-byte pairs {fragmented} TSC ticks among 10000 holes, {fresh} among 16 (ratio {}.{:02})",
            total >> 10, fragmented / fresh.max(1), fragmented * 100 / fresh.max(1) % 100);
        assert_eq!(after, before, "the blocks' frees restore the free bytes");
        assert!(
            most <= HEAP_STEP_BUDGET,
            "{most} steps in one operation (budget {HEAP_STEP_BUDGET})"
        );
        assert!(least > 0, "an operation counted {least} steps");
    });

    ktest!(heap_round_trips_every_class, {
        // Every size class and buddy orders 0 to 4: what is written survives, the requested
        // alignment holds, and a freed block is the next one handed out.
        let sizes = [16, 32, 64, 128, 256, 512, 1024, 2048]
            .into_iter()
            .chain((0..=4).map(|order| 4096 << order));
        for size in sizes {
            for len in [size / 2 + 1, size] {
                let l = layout(len);
                let blocks: Vec<*mut u8> = (0..8)
                    .map(|i| {
                        let p = take(l);
                        assert!(!p.is_null(), "{len} bytes");
                        // SAFETY: `p` holds `len` bytes.
                        unsafe { core::ptr::write_bytes(p, i as u8 ^ 0x5a, len) };
                        p
                    })
                    .collect();
                for (i, &p) in blocks.iter().enumerate() {
                    // SAFETY: written above, still allocated.
                    let bytes = unsafe { core::slice::from_raw_parts(p, len) };
                    assert!(bytes.iter().all(|&b| b == i as u8 ^ 0x5a), "{len} bytes");
                    // SAFETY: allocated above with this layout.
                    unsafe { give(p, l) };
                }
                // SAFETY: each freed once, with the layout it was taken with.
                unsafe {
                    let a = take(l);
                    give(a, l);
                    let c = take(l);
                    assert_eq!(a, c, "{len} bytes: a freed block is handed out again");
                    give(c, l);
                }
            }
        }
        // Alignment above the size: met by a larger class, or by a buddy order.
        for align in [32, 256, 2048, 4096, 8192, 64 << 10] {
            let l = Layout::from_size_align(24, align).expect("a layout");
            // SAFETY: freed once, with the layout it was taken with.
            unsafe {
                let p = take(l);
                assert!(
                    !p.is_null() && p.addr().is_multiple_of(align),
                    "aligned to {align}"
                );
                give(p, l);
            }
        }
    });

    ktest!(heap_pinned_within_the_charge, {
        // The review's attack: in each size class in turn, a job allocates to its cap, then
        // frees all but one object on each slab page. Its pages are its own, charged whole, so
        // it pins no more of the heap than it is charged, and is charged no more than its cap.
        // (Before jobs owned their pages, charged by the objects it kept, it pinned about ten
        // times its charge.)
        use sumi_abi::JobLimits;
        const CAP: u64 = 256 << 10;
        // The other cores' allocations meanwhile.
        const SLACK: usize = 64 << 10;
        let job = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: CAP,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job");
        let mut held: Vec<(*mut u8, Layout)> = Vec::with_capacity(4096);
        let mut batch: Vec<(*mut u8, Layout)> = Vec::with_capacity(CAP as usize / 16);
        let free_before = free_bytes();
        for class in (4..12).map(|s| 1usize << s) {
            let l = layout(class);
            while let Ok(p) = charging(&job, headroom(l), || take(l)) {
                assert!(!p.is_null());
                batch.push((p, l));
            }
            batch.sort_unstable_by_key(|&(p, _)| p as usize);
            let mut last = usize::MAX;
            for (p, l) in batch.drain(..) {
                let page = p as usize / PAGE;
                if page == last {
                    // SAFETY: from `take(l)`, not used again.
                    unsafe { give(p, l) };
                } else {
                    last = page;
                    held.push((p, l));
                }
            }
        }
        let charged = job.usage().kernel_bytes;
        let pages = held_bytes(&job);
        let taken = free_before.saturating_sub(free_bytes());
        kinfo!(tag: "heap", "{} objects kept: {charged} bytes charged (cap {CAP}), {pages} bytes of pages held, {taken} bytes of heap pinned", held.len());
        for (p, l) in held.drain(..) {
            // SAFETY: from `take(l)`, not used again.
            unsafe { give(p, l) };
        }
        assert_eq!(
            job.usage().kernel_bytes,
            0,
            "every page went with its charge"
        );
        settle_releases();
        assert_eq!(
            Arc::strong_count(&job),
            1,
            "the pages' reference was given back"
        );
        assert_eq!(pages, charged, "charged exactly the pages it holds");
        assert!(charged <= CAP, "{charged} bytes charged past the cap {CAP}");
        assert!(
            taken <= charged as usize + SLACK,
            "{taken} bytes of heap pinned for {charged} charged"
        );
        assert_eq!(overruns(), 0);
    });

    ktest!(scope_past_the_cap_takes_nothing, {
        // An operation whose headroom does not fit its job's room fails with `NoMemory` before
        // anything is built: the job's charge and the heap's free bytes are where they were.
        // With a page more room, the same operation succeeds, within the cap.
        use crate::object::channel::{self, CHANNEL_HEADROOM};
        use crate::object::job::{ChargeKind, KERNEL_BYTES_MIN};
        use sumi_abi::{Error, JobLimits};
        let job = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: KERNEL_BYTES_MIN,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job");
        let short = KERNEL_BYTES_MIN - (CHANNEL_HEADROOM - PAGE_BYTES);
        let fill = Job::charge(&job, ChargeKind::KernelBytes, short).unwrap();
        let (usage, free) = (job.usage(), free_bytes());
        let built = charging(&job, CHANNEL_HEADROOM, || panic!("built past the cap"));
        assert_eq!(built.err(), Some(Error::NoMemory));
        assert_eq!(channel::create(&job).err(), Some(Error::NoMemory));
        assert_eq!((job.usage(), free_bytes()), (usage, free));
        drop(fill);
        let fill = Job::charge(&job, ChargeKind::KernelBytes, short - PAGE_BYTES).unwrap();
        let ends = channel::create(&job).expect("room for a channel");
        let charged = job.usage().kernel_bytes;
        assert!(charged <= KERNEL_BYTES_MIN);
        assert_eq!(charged, short - PAGE_BYTES + held(&job));
        drop((ends, fill));
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(overruns(), 0);
    });

    /// The job [`scope_sleeper`]s allocate for, and whether to start.
    static PARKED_JOB: crate::sync::IrqSpinLock<Option<Arc<Job>>> =
        crate::sync::IrqSpinLock::new(None);
    static PARKED_GO: AtomicBool = AtomicBool::new(false);
    /// Scopes opened, refused at the start, nested scopes refused, and threads done.
    static PARKED_OPENED: AtomicU32 = AtomicU32::new(0);
    static PARKED_REFUSED: AtomicU32 = AtomicU32::new(0);
    static PARKED_INNER_REFUSED: AtomicU32 = AtomicU32::new(0);
    static PARKED_DONE: AtomicU32 = AtomicU32::new(0);
    const PARKED_THREADS: u32 = 12;
    const PARKED_ROUNDS: u32 = 20;
    /// Pages a scope takes: half, then a sleep (parked mid-scope), then the rest.
    const PARKED_PAGES: usize = 8;

    /// Opens scopes on [`PARKED_JOB`] for [`PARKED_PAGES`] pages, sleeping and spinning (to be
    /// preempted) in the middle of each, with a nested scope that often finds no room.
    fn scope_sleeper() {
        let job = PARKED_JOB.lock().clone().expect("a job");
        let start = time::nanos_since_boot();
        while !PARKED_GO.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot() - start < 60_000_000_000,
                "the go never came"
            );
            crate::sched::yield_now();
        }
        let page = |_| {
            // SAFETY: zeroes are a valid `[u8; 4096]`.
            unsafe { Box::<[u8; PAGE]>::new_zeroed().assume_init() }
        };
        for round in 0..PARKED_ROUNDS {
            let built = charging(&job, (PARKED_PAGES * PAGE) as u64, || {
                let first: [Box<[u8; PAGE]>; PARKED_PAGES / 2] = core::array::from_fn(page);
                crate::sched::sleep(200_000 + u64::from(round % 3) * 300_000);
                let start = time::nanos_since_boot();
                while time::nanos_since_boot() - start < 2_000_000 {
                    core::hint::spin_loop();
                }
                let rest: [Box<[u8; PAGE]>; PARKED_PAGES / 2] = core::array::from_fn(page);
                let inner = charging(&job, 4 * PAGE as u64, || {
                    let more: [Box<[u8; PAGE]>; 4] = core::array::from_fn(page);
                    crate::sched::sleep(100_000);
                    black_box(more)
                });
                if inner.is_err() {
                    PARKED_INNER_REFUSED.fetch_add(1, Ordering::SeqCst);
                }
                black_box((first, rest, inner))
            });
            match built {
                Ok(pages) => {
                    PARKED_OPENED.fetch_add(1, Ordering::SeqCst);
                    drop(pages);
                }
                Err(_) => {
                    PARKED_REFUSED.fetch_add(1, Ordering::SeqCst);
                    crate::sched::sleep(100_000);
                }
            }
        }
        PARKED_DONE.fetch_add(1, Ordering::SeqCst);
    }

    ktest!(parked_scopes_stay_within_the_charge, {
        // Twelve threads on every core compete for a job with room for 32 pages, each scope
        // asking for 8 (and a nested 4), parked asleep and preempted in the middle of each:
        // many scopes are refused at the start. Sampled throughout, the heap the threads take
        // never passes what the job may be charged (its cap), the job's charge never passes
        // its cap, and no scope outruns its headroom.
        use sumi_abi::JobLimits;
        const CAP: u64 = 128 << 10;
        // The other cores' own allocations meanwhile (the deferred-work thread, the log).
        const SLACK: usize = 64 << 10;
        let job = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: CAP,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job");
        *PARKED_JOB.lock() = Some(Arc::clone(&job));
        PARKED_GO.store(false, Ordering::SeqCst);
        for counter in [
            &PARKED_OPENED,
            &PARKED_REFUSED,
            &PARKED_INNER_REFUSED,
            &PARKED_DONE,
        ] {
            counter.store(0, Ordering::SeqCst);
        }
        let cores = crate::arch::smp::cores();
        let threads: Vec<_> = (0..PARKED_THREADS)
            .map(|i| {
                crate::sched::spawn_kernel_on(i % cores, scope_sleeper, "scope-sleeper")
                    .expect("room for a thread")
            })
            .collect();
        let free_before = free_bytes();
        PARKED_GO.store(true, Ordering::SeqCst);
        let (mut most_taken, mut most_charged, mut samples) = (0, 0, 0u64);
        let start = time::nanos_since_boot();
        while PARKED_DONE.load(Ordering::SeqCst) < PARKED_THREADS {
            assert!(
                time::nanos_since_boot() - start < 60_000_000_000,
                "the scope threads did not finish within 60 s"
            );
            let taken = free_before.saturating_sub(free_bytes());
            let charged = job.usage().kernel_bytes;
            most_taken = most_taken.max(taken);
            most_charged = most_charged.max(charged);
            samples += 1;
            assert!(
                taken <= CAP as usize + SLACK,
                "{taken} bytes of heap taken, cap {CAP}"
            );
            assert!(charged <= CAP, "{charged} bytes charged, cap {CAP}");
            core::hint::spin_loop();
        }
        for id in threads {
            assert_eq!(
                crate::sched::join_within(id, 60_000_000_000),
                crate::sched::ExitStatus::Exited(0)
            );
        }
        PARKED_JOB.lock().take();
        let (opened, refused, inner) = (
            PARKED_OPENED.load(Ordering::SeqCst),
            PARKED_REFUSED.load(Ordering::SeqCst),
            PARKED_INNER_REFUSED.load(Ordering::SeqCst),
        );
        kinfo!(tag: "heap", "parked scopes: {opened} built, {refused} refused at the start, {inner} nested refused; at most {most_charged} bytes charged and {most_taken} of heap taken (cap {CAP}) over {samples} samples");
        assert_eq!(opened + refused, PARKED_THREADS * PARKED_ROUNDS);
        assert!(
            opened > 0 && refused > 0,
            "the job was never full, or never had room"
        );
        assert!(most_charged > CAP / 2);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(overruns(), 0);
    });

    ktest!(heap_out_of_memory_is_null, {
        // Single requests that cannot fit (pre-flight F4: the shared heap is never exhausted,
        // so the other cores' allocations go on).
        let before = free_bytes();
        let cannot = [
            Layout::from_size_align(before + 4096, 4096),
            Layout::from_size_align(HEAP_SIZE as usize + 1, 8),
            Layout::from_size_align(2 * HEAP_SIZE as usize, 4096),
            Layout::from_size_align(16, 2 * HEAP_SIZE as usize),
        ];
        for l in cannot {
            let l = l.expect("a layout");
            let p = take(l);
            assert!(p.is_null(), "{} bytes aligned to {}", l.size(), l.align());
        }
        assert_eq!(free_bytes(), before, "a refused request takes nothing");
        // Blocks taken and given back restore the free bytes.
        let layouts = [layout(1 << 20), layout(64 << 10), layout(100), layout(3000)];
        let taken: Vec<*mut u8> = layouts
            .iter()
            .map(|&l| {
                let p = take(l);
                assert!(!p.is_null());
                p
            })
            .collect();
        assert!(free_bytes() < before);
        for (&p, &l) in taken.iter().zip(&layouts) {
            // SAFETY: allocated above with this layout.
            unsafe { give(p, l) };
        }
        drop(taken);
        assert_eq!(free_bytes(), before, "the frees restore the free bytes");
    });

    ktest!(heap_worst_case_steps_add_up, {
        // The step count of the whole worst case, on a heap of its own whose region is one
        // order-14 block: a 16-byte object asked of it. The block leaves its list (1), splits
        // 14 times, each half put on a list (2 each), the new slab page goes on its owner's
        // class list (1) and the object is taken (1): 31. The free mirrors it: the object goes
        // on its page's list (1), the page leaves its owner's class list (1), merges 14 times
        // (2 each) and the block goes on its list (1): 31. The same for the kernel's own pages
        // and for a page joining and leaving a job (whose count and reference cost no step).
        // Only the first page of the region is touched (the metadata is outside it), so the
        // region is one real page, and the rest of its 64 MiB is never written.
        let page = Layout::from_size_align(PAGE, PAGE).expect("a layout");
        let base = take(page);
        assert!(!base.is_null());
        let job = Job::new_child(&Job::root(), sumi_abi::JobLimits::UNLIMITED, false)
            .expect("room for a job");
        for owner in [KERNEL, owner_of(Arc::as_ptr(&job))] {
            // SAFETY: a `Heap` of all zeroes is valid (integers and `Kind::Other`), an empty
            // heap.
            let mut heap: Box<Heap> = unsafe { Box::new_zeroed().assume_init() };
            heap.base = base.addr();
            heap.give_pages(0, TOP);
            let ((p, joined), a) = budget::measure(|| heap.alloc(layout(16), owner));
            assert_eq!((p, joined), (base, 1), "the first object of a new page");
            // SAFETY: allocated just above with this layout, not used.
            let ((who, left), f) = budget::measure(|| unsafe { heap.dealloc(p, layout(16)) });
            assert_eq!((who, left), (owner, 1));
            if owner != KERNEL {
                assert_eq!(held(&job), PAGE_BYTES, "the page joined the job");
                leave(&job, left);
                settle_releases();
            }
            kinfo!(tag: "heap", "worst case from an order-{TOP} block ({}): {a} steps to allocate, {f} to free (budget {HEAP_STEP_BUDGET})",
                if owner == KERNEL { "the kernel's page" } else { "a job's page" });
            assert_eq!((a, f), (2 * TOP as u64 + 3, 2 * TOP as u64 + 3));
            assert!(a <= HEAP_STEP_BUDGET && f <= HEAP_STEP_BUDGET);
            assert_eq!(heap.free_pages, 1 << TOP, "merged back into one block");
            assert!(heap.is_free(TOP, 0));
            assert_eq!(heap.kernel_pages, 0);
            drop(heap);
        }
        assert_eq!(held(&job), 0);
        assert_eq!(
            Arc::strong_count(&job),
            1,
            "the page's reference was given back"
        );
        // SAFETY: allocated above with this layout.
        unsafe { give(base, page) };
    });

    ktest!(heap_in_a_panic_is_only_tried, {
        // Once a panic has begun, the heap's lock is only tried: a halted core may hold it, or
        // a ticket for it, for good. Held here, it is refused at once rather than waited for.
        let held = HEAP.lock();
        assert!(lock_heap(true).is_none(), "taken while held");
        drop(held);
        assert!(lock_heap(true).is_some(), "free");
        assert!(lock_heap(false).is_some());
    });
}
