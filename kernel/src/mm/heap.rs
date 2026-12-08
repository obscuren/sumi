//! Kernel heap: a fixed, eagerly mapped region of 64 MiB, handed out by size-class slabs over a
//! buddy allocator, so that every allocation and free takes a bounded number of steps however
//! users fragment it (invariant L7).
//!
//! **Size classes.** A request whose size and alignment are both at most 2048 bytes is served
//! by the smallest of eight classes, 16, 32, 64, 128, 256, 512, 1024 and 2048 bytes, that holds
//! the larger of the two. A class carves 4 KiB slab pages into objects of its size, each
//! aligned to it. A slab page keeps its own list of free objects, linked through their first
//! two bytes, and a bump index for the objects never yet handed out (carved lazily: a new page
//! costs one step, not one per object). The pages of a class with a free object are on the
//! class's doubly linked list of partial pages; a page whose last object is freed goes back to
//! the buddy allocator at once. So an object's alloc and free are O(1).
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
//! a half on a list, the new slab page put on its class's list and its object taken (and a free
//! the same way back); `HEAP_STEP_BUDGET` is 32. `heap_steps_bounded_when_fragmented` checks it
//! with 10 000 holes, `heap_worst_case_steps_add_up` checks the count of a whole split.
//!
//! **Metadata.** All of it is static, outside the region: a side table indexed by page number
//! (list links, a slab page's counts, what a page is the start of), the list heads, the masks
//! and the bitmaps. So the region stays one order-14 block, and the allocator writes into a
//! freed block nothing but a slab object's link. The buddy free lists' links are in the side
//! table too, not inside the free blocks (a departure from the pre-flight ruling F2, accepted):
//! a stray write into a freed block cannot corrupt them.
//!
//! **Charges.** A job pays for the block its object takes, not the bytes asked for:
//! [`charged_size`], and the helpers built on it ([`box_bytes`], [`arc_bytes`],
//! [`array_bytes`]), give the cost every `kernel_bytes` charge is made of. Rounding up to a
//! class or an order can double a request, so charging the bytes asked for would let jobs
//! within their caps take up to twice the heap they pay for.
//!
//! **Lock.** One `IrqSpinLock<Heap>`, the fair ticket lock: interrupts are off while a core
//! waits for it and while it holds it. A leaf of the lock order (L6): nothing is taken under it.
//! It is used from every context that allocates, the deferred-work thread included (never from
//! an interrupt handler: X7). Once a panic has begun it is only tried, never waited for (a
//! halted core may hold it, or a ticket for it): an allocation that cannot have it then fails
//! (null), and a free leaks its block. The panic path itself allocates nothing.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr;

use x86_64::VirtAddr;
use x86_64::structures::paging::PageTableFlags;

use crate::klog::kok;
use crate::mm::{pmm, vmm};
use crate::sync::{IrqSpinGuard, IrqSpinLock};

pub const HEAP_START: u64 = 0xFFFF_E000_0000_0000;
pub const HEAP_SIZE: u64 = 64 << 20;

/// A slab page, and the unit of the buddy allocator.
const PAGE: usize = 4096;
/// Pages in the region.
const PAGES: usize = HEAP_SIZE as usize / PAGE;
/// The highest buddy order: one block of `PAGE << TOP` bytes, the whole region.
const TOP: usize = 14;
const ORDERS: usize = TOP + 1;
/// The smallest size class; class `c` holds objects of `SMALLEST << c` bytes.
const SMALLEST: usize = 16;
const CLASSES: usize = 8;
/// The largest size class.
const LARGEST: usize = SMALLEST << (CLASSES - 1);

const _: () = assert!(PAGE << TOP == HEAP_SIZE as usize);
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
    };
}

/// The list a page is on.
#[derive(Clone, Copy)]
enum List {
    /// The free blocks of a buddy order.
    Free(usize),
    /// The partial slab pages of a size class.
    Partial(usize),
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

/// The heap bytes an allocation of `layout` takes: the size of its class or of its buddy
/// block, not the bytes asked for. Jobs are charged this for what they make (as Linux charges
/// a memory cgroup a slab object's whole size), so the heap their objects take is never more
/// than their `kernel_bytes` charges. 0 for an empty layout (nothing is allocated); a request
/// the heap can never serve (above 64 MiB) counts its own size, since it fails anyway.
pub const fn charged_size(layout: Layout) -> usize {
    if layout.size() == 0 {
        return 0;
    }
    match fit(layout) {
        Some(Fit::Class(class)) => SMALLEST << class,
        Some(Fit::Order(order)) => PAGE << order,
        None => layout.size(),
    }
}

/// [`charged_size`] of `size` bytes aligned to `align` (a power of two), as a charge.
const fn charged(size: usize, align: usize) -> u64 {
    match Layout::from_size_align(size, align) {
        Ok(layout) => charged_size(layout) as u64,
        // Larger than any allocation can be: it fails anyway.
        Err(_) => u64::MAX,
    }
}

/// What a `Box<T>` takes: also a linked-list node, whose `T` is the node.
pub const fn box_bytes<T>() -> u64 {
    charged(size_of::<T>(), align_of::<T>())
}

/// What an `Arc<T>` takes: its two counts and the `T` in one block (`ArcInner`, `repr(C)`).
pub const fn arc_bytes<T>() -> u64 {
    let align = if align_of::<T>() > align_of::<usize>() {
        align_of::<T>()
    } else {
        align_of::<usize>()
    };
    let data = (2 * size_of::<usize>()).next_multiple_of(align_of::<T>());
    charged((data + size_of::<T>()).next_multiple_of(align), align)
}

/// What a buffer of `n` `T`s takes (a `Vec<T>` or `String` of exactly that capacity).
pub const fn array_bytes<T>(n: usize) -> u64 {
    match size_of::<T>().checked_mul(n) {
        Some(size) => charged(size, align_of::<T>()),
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
    /// The first partial page of each class.
    partial: [Link; CLASSES],
    /// Pages in free blocks.
    free_pages: usize,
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
        }
    }

    fn head(&mut self, list: List) -> &mut Link {
        match list {
            List::Free(order) => &mut self.free_heads[order],
            List::Partial(class) => &mut self.partial[class],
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

    /// An object of `class`: from the first partial page, else from a new slab page. At most
    /// `1 + 2 * 14 + 2` steps (a new page split off an order-14 block).
    fn alloc_object(&mut self, class: usize) -> *mut u8 {
        let size = SMALLEST << class;
        let per_page = (PAGE / size) as u16;
        let page = match self.partial[class] {
            NONE => {
                let Some(page) = self.take_pages(0) else {
                    return ptr::null_mut();
                };
                self.meta[page] = PageMeta {
                    kind: Kind::Slab,
                    class_or_order: class as u8,
                    ..PageMeta::EMPTY
                };
                self.push(List::Partial(class), page);
                page
            }
            head => usize::from(head) - 1,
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
            assert!(m.free <= per_page, "heap: a free object's link is corrupt");
            index
        } else {
            m.carved += 1;
            usize::from(m.carved) - 1
        };
        m.used += 1;
        if m.used == per_page {
            self.unlink(List::Partial(class), page);
        }
        (page_address + index * size) as *mut u8
    }

    /// Frees the object at `offset` (from the region's start) of `class`. At most
    /// `2 + 2 * 14 + 1` steps (the page's last object, merged up to order 14).
    ///
    /// # Safety
    ///
    /// The object was handed out by [`alloc_object`](Heap::alloc_object) of `class`, and is
    /// not used again.
    unsafe fn free_object(&mut self, offset: usize, class: usize) {
        let size = SMALLEST << class;
        let per_page = (PAGE / size) as u16;
        let page = offset / PAGE;
        let m = self.meta[page];
        assert!(
            m.kind == Kind::Slab
                && usize::from(m.class_or_order) == class
                && offset.is_multiple_of(size)
                && m.used > 0,
            "heap: free of {size} bytes at offset {offset:#x}, not an object of that class in use"
        );
        // Putting the object on the page's free list.
        step();
        // SAFETY: the object is the caller's to give back (in the region, aligned to 16): its
        // first two bytes become its link.
        unsafe { ((self.base + offset) as *mut u16).write(m.free) };
        let m = &mut self.meta[page];
        m.free = link((offset % PAGE) / size);
        let was_full = m.used == per_page;
        m.used -= 1;
        if m.used == 0 {
            if !was_full {
                self.unlink(List::Partial(class), page);
            }
            self.meta[page] = PageMeta::EMPTY;
            self.give_pages(page, 0);
        } else if was_full {
            self.push(List::Partial(class), page);
        }
    }

    /// Allocates `layout` (null if it cannot be served).
    fn alloc(&mut self, layout: Layout) -> *mut u8 {
        match fit(layout) {
            Some(Fit::Class(class)) => self.alloc_object(class),
            Some(Fit::Order(order)) => match self.take_pages(order) {
                Some(page) => {
                    self.meta[page] = PageMeta {
                        kind: Kind::Block,
                        class_or_order: order as u8,
                        ..PageMeta::EMPTY
                    };
                    self.address(page) as *mut u8
                }
                None => ptr::null_mut(),
            },
            None => ptr::null_mut(),
        }
    }

    /// Frees `ptr`, allocated by [`alloc`](Heap::alloc) with `layout` (asserted where it costs
    /// nothing: in the region, of the class or order that layout gives, in use).
    ///
    /// # Safety
    ///
    /// `ptr` was handed out by [`alloc`](Heap::alloc) with `layout`, and is not used again.
    unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout) {
        let offset = ptr.addr().wrapping_sub(self.base);
        assert!(
            offset < PAGES * PAGE,
            "heap: free of {ptr:p}, outside the heap"
        );
        match fit(layout) {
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
            }
            None => panic!("heap: free of {ptr:p} with a layout no allocation has"),
        }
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

/// The global allocator: [`HEAP`] under its lock.
struct KernelHeap;

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap;

// SAFETY: `Heap::alloc` hands out blocks of at least the layout's size, aligned to it (a class
// at least as large as both, or a block aligned to its size, which is at least both), each
// in the mapped region and handed out once until freed; the lock makes it one caller at a
// time. A panic's untaken lock returns null, as out of memory does.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match lock_heap(crate::panic::in_progress()) {
            Some(mut heap) => heap.alloc(layout),
            None => ptr::null_mut(),
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // In a panic, a block whose free cannot have the lock is leaked.
        if let Some(mut heap) = lock_heap(crate::panic::in_progress()) {
            // SAFETY: forwarded under the caller's `GlobalAlloc::dealloc` contract.
            unsafe { heap.dealloc(ptr, layout) };
        }
    }
}

/// Maps the whole heap region and hands it to the allocator as one order-14 block.
pub fn init() {
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    {
        let mut k = vmm::kernel().lock();
        for off in (0..HEAP_SIZE).step_by(PAGE) {
            let frame = pmm::alloc_frame().expect("heap: out of frames");
            k.map(VirtAddr::new(HEAP_START + off), frame, flags)
                .expect("heap: mapping failed");
        }
    }
    {
        let mut heap = HEAP.lock();
        assert_eq!(heap.base, 0, "heap: init called twice");
        heap.base = HEAP_START as usize;
        heap.give_pages(0, TOP);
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

    use super::{HEAP, HEAP_SIZE, Heap, PAGE, TOP, free_bytes, lock_heap};
    use crate::klog::kinfo;
    use crate::ktest::ktest;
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
        // The step count of a whole split and merge, on a heap of its own: one free block of
        // order 6 (a region taken from the kernel heap), and a 16-byte object asked of it. The
        // block leaves its list (1), splits 6 times, each half put on a list (2 each), the new
        // slab page goes on its class's list (1) and the object is taken (1); the free mirrors
        // it. From an order-14 block the same is 2 * 14 + 3 = 31 steps: within the budget.
        const ORDER: usize = 6;
        let region = Layout::from_size_align(PAGE << ORDER, PAGE << ORDER).expect("a layout");
        let base = take(region);
        assert!(!base.is_null());
        // SAFETY: a `Heap` of all zeroes is valid (integers and `Kind::Other`), an empty heap.
        let mut heap: Box<Heap> = unsafe { Box::new_zeroed().assume_init() };
        heap.base = base.addr();
        heap.give_pages(0, ORDER);
        let (p, a) = budget::measure(|| heap.alloc(layout(16)));
        assert_eq!(p, base, "the first object of the first page");
        // SAFETY: allocated just above with this layout, not used.
        let ((), f) = budget::measure(|| unsafe { heap.dealloc(p, layout(16)) });
        assert_eq!((a, f), (2 * ORDER as u64 + 3, 2 * ORDER as u64 + 3));
        assert_eq!(heap.free_pages, 1 << ORDER, "merged back into one block");
        assert!(heap.is_free(ORDER, 0));
        assert!(2 * TOP as u64 + 3 <= HEAP_STEP_BUDGET);
        drop(heap);
        // SAFETY: allocated above with this layout.
        unsafe { give(base, region) };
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
